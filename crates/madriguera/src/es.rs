//! Capa de entrada/salida.
//!
//! Todo acceso a disco pasa por aquí para que el resto del motor funcione igual
//! con un archivo local, una unidad de red de Windows (`\\servidor\recurso`) o
//! un montaje CIFS en Linux.
//!
//! Decisiones tomadas a partir de lo aprendido en producción:
//!
//! - **Lecturas por posición, sin `mmap`.** Sobre un recurso compartido, si otro
//!   proceso trunca o reescribe el archivo, un `mmap` puede tumbar el proceso.
//!   `pread` (Unix) y `ReadFile` con offset (Windows) solo devuelven un error.
//! - **Firma del archivo.** Tamaño y fecha de modificación permiten detectar
//!   que otro equipo cambió el archivo y descartar cualquier caché.
//! - **Nombres sin distinguir mayúsculas, pero deterministas.** Un montaje CIFS
//!   sin `serverino` trata `X.FPT` y `X.fpt` como dos archivos con cachés
//!   distintas. Siempre se abre el nombre exacto que devuelve el listado del
//!   directorio, de modo que todos los procesos usan el mismo.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::{Error, Resultado};

/// Huella de un archivo para detectar cambios hechos por otros procesos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Firma {
    pub tamano: u64,
    pub modificado: Option<SystemTime>,
}

/// Origen de bytes con lectura por posición.
///
/// Es un trait para poder añadir otros orígenes (por ejemplo, un cliente SMB
/// integrado) sin tocar los lectores de formato.
pub trait Origen: Send + Sync {
    /// Ruta con la que se identificó el origen (para mensajes de error).
    fn ruta(&self) -> &Path;

    /// Lee hasta `buf.len()` bytes desde `offset`. Devuelve los bytes leídos;
    /// menos de los pedidos solo al llegar al final del archivo.
    fn leer_en(&self, offset: u64, buf: &mut [u8]) -> Resultado<usize>;

    /// Firma actual (consulta el sistema de archivos cada vez).
    fn firma(&self) -> Resultado<Firma>;

    /// Lee exactamente `buf.len()` bytes o devuelve error.
    fn leer_exacto(&self, offset: u64, buf: &mut [u8]) -> Resultado<()> {
        let leidos = self.leer_en(offset, buf)?;
        if leidos != buf.len() {
            return Err(Error::LecturaIncompleta {
                ruta: self.ruta().to_path_buf(),
                offset,
                esperados: buf.len(),
                leidos,
            });
        }
        Ok(())
    }
}

/// Archivo en disco local o en una carpeta compartida ya accesible como ruta.
#[derive(Debug)]
pub struct Archivo {
    ruta: PathBuf,
    archivo: File,
}

impl Archivo {
    /// Abre en solo lectura.
    pub fn abrir(ruta: impl AsRef<Path>) -> Resultado<Self> {
        let ruta = ruta.as_ref().to_path_buf();
        let archivo = File::open(&ruta).map_err(|e| Error::de_es(&ruta, e))?;
        Ok(Self { ruta, archivo })
    }
}

impl Origen for Archivo {
    fn ruta(&self) -> &Path {
        &self.ruta
    }

    fn leer_en(&self, offset: u64, buf: &mut [u8]) -> Resultado<usize> {
        let mut total = 0;
        while total < buf.len() {
            let n = leer_en_plataforma(&self.archivo, &mut buf[total..], offset + total as u64)
                .map_err(|e| Error::de_es_lectura(&self.ruta, e))?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }

    fn firma(&self) -> Resultado<Firma> {
        firma_de(&self.archivo).map_err(|e| Error::de_es(&self.ruta, e))
    }
}

/// Archivo abierto en lectura y escritura, para las fuentes de pruebas.
///
/// Escribe por posición, igual que lee: nunca usa el cursor implícito.
#[derive(Debug)]
pub struct ArchivoEscritura {
    ruta: PathBuf,
    archivo: File,
}

impl ArchivoEscritura {
    /// Abre un archivo existente en lectura y escritura. No lo crea.
    pub fn abrir(ruta: impl AsRef<Path>) -> Resultado<Self> {
        let ruta = ruta.as_ref().to_path_buf();
        let archivo = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&ruta)
            .map_err(|e| Error::de_es(&ruta, e))?;
        Ok(Self { ruta, archivo })
    }

    /// Ejecuta `f` con el archivo abierto.
    fn con_es<R>(&self, f: impl FnOnce(&File) -> R) -> R {
        f(&self.archivo)
    }

    /// Escribe todos los bytes en `offset`.
    pub fn escribir_en(&self, offset: u64, bytes: &[u8]) -> Resultado<()> {
        let mut total = 0;
        while total < bytes.len() {
            let n = self
                .con_es(|a| escribir_en_plataforma(a, &bytes[total..], offset + total as u64))
                .map_err(|e| Error::de_es_lectura(&self.ruta, e))?;
            if n == 0 {
                return Err(Error::Es {
                    ruta: self.ruta.clone(),
                    fuente: std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "la escritura no avanzó",
                    ),
                });
            }
            total += n;
        }
        Ok(())
    }

    /// Tamaño real del archivo. No se fía del de `stat`: sobre CIFS los
    /// atributos se guardan hasta `actimeo` y otro equipo puede haberlo hecho
    /// crecer; lee desde el tamaño conocido hasta el final. Con un bloqueo SMB
    /// tomado, el cliente CIFS no usa su caché de datos para ese archivo.
    pub fn tamano_actual(&self) -> Resultado<u64> {
        let mut tamano = self.firma()?.tamano;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = self.leer_en(tamano, &mut buf)?;
            tamano += n as u64;
            if n < buf.len() {
                return Ok(tamano);
            }
        }
    }

    /// Comprueba que se puede escribir en este archivo junto a otros
    /// equipos, y devuelve su tamaño real. Hay que llamarla con los
    /// bloqueos tomados y antes de escribir.
    ///
    /// En Linux, una carpeta de red montada por CIFS con caché (lo normal,
    /// `cache=strict`) no sirve: el kernel guarda hasta dónde cree que llega
    /// el archivo, y al escribir manda ceros encima de lo que otro equipo
    /// acaba de añadir. No hay forma fiable de evitarlo desde el programa; con
    /// `cache=none` no pasa (`docs/LECCIONES.md`, 20m). Además comprueba con
    /// `statx` (`AT_STATX_FORCE_SYNC`) que el sistema ve el tamaño real.
    pub fn asegurar_tamano(&self) -> Resultado<u64> {
        if let Some(motivo) = montaje_inseguro(&self.ruta) {
            return Err(Error::EscrituraNoPermitida {
                tabla: self.ruta.clone(),
                motivo,
            });
        }
        let mut intentos = 0;
        loop {
            let real = self.tamano_actual()?;
            let visto = self
                .con_es(tamano_del_sistema)
                .map_err(|e| Error::de_es(&self.ruta, e))?;
            if visto == real {
                return Ok(real);
            }
            intentos += 1;
            if intentos >= 20 {
                return Err(Error::Es {
                    ruta: self.ruta.clone(),
                    fuente: std::io::Error::other(format!(
                        "el sistema ve el archivo con {visto} bytes y tiene {real}: \
                         escribir rellenaría con ceros lo que añadió otro"
                    )),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// Intenta bloquear en exclusiva `largo` bytes desde `offset`, sin
    /// esperar. `Ok(false)` si otro proceso (u otra apertura) los tiene.
    ///
    /// En Linux es un bloqueo OFD (de esta apertura: no se suelta al cerrar
    /// otra del mismo archivo); sobre CIFS el servidor lo aplica a todos los
    /// clientes, también a FoxPro en Windows. En Windows, `LockFileEx`.
    pub fn intentar_bloquear(&self, offset: u64, largo: u64) -> Resultado<bool> {
        bloquear_en_plataforma(&self.archivo, offset, largo, true)
            .map_err(|e| Error::de_es(&self.ruta, e))
    }

    /// Suelta un bloqueo tomado con [`Self::intentar_bloquear`].
    pub fn desbloquear(&self, offset: u64, largo: u64) -> Resultado<()> {
        bloquear_en_plataforma(&self.archivo, offset, largo, false)
            .map(|_| ())
            .map_err(|e| Error::de_es(&self.ruta, e))
    }

    /// Lleva a disco lo escrito (`fsync` de los datos). Es lo que ordena las
    /// escrituras: ver `docs/LECCIONES.md`, 17.
    pub fn sincronizar(&self) -> Resultado<()> {
        self.con_es(File::sync_data)
            .map_err(|e| Error::de_es(&self.ruta, e))
    }
}

impl Origen for ArchivoEscritura {
    fn ruta(&self) -> &Path {
        &self.ruta
    }

    fn leer_en(&self, offset: u64, buf: &mut [u8]) -> Resultado<usize> {
        let mut total = 0;
        while total < buf.len() {
            let n = self
                .con_es(|a| leer_en_plataforma(a, &mut buf[total..], offset + total as u64))
                .map_err(|e| Error::de_es_lectura(&self.ruta, e))?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }

    fn firma(&self) -> Resultado<Firma> {
        self.con_es(firma_de)
            .map_err(|e| Error::de_es(&self.ruta, e))
    }
}

#[cfg(unix)]
fn escribir_en_plataforma(archivo: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match archivo.write_at(buf, offset) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

#[cfg(windows)]
fn escribir_en_plataforma(archivo: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    loop {
        match archivo.seek_write(buf, offset) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

/// Tamaño y fecha del archivo. El tamaño se pide al servidor
/// ([`tamano_del_sistema`]): sobre CIFS con `cache=none`, el que guarda Linux
/// puede venir de un listado de la carpeta, y Windows actualiza ahí el tamaño
/// tarde (se ha visto 0 en un archivo de 10 KB recién copiado).
fn firma_de(archivo: &File) -> std::io::Result<Firma> {
    let meta = archivo.metadata()?;
    Ok(Firma {
        tamano: tamano_del_sistema(archivo)?.max(meta.len()),
        modificado: meta.modified().ok(),
    })
}

/// Si `ruta` está en una carpeta de red montada por CIFS sin `cache=none`,
/// el motivo por el que no se puede escribir en ella junto a otros equipos.
#[cfg(target_os = "linux")]
fn montaje_inseguro(ruta: &Path) -> Option<String> {
    let ruta = std::fs::canonicalize(ruta).ok()?;
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    montaje_inseguro_en(&ruta, &mountinfo)
}

#[cfg(not(target_os = "linux"))]
fn montaje_inseguro(_ruta: &Path) -> Option<String> {
    None
}

/// Busca en `/proc/self/mountinfo` el montaje de `ruta` (el punto de montaje
/// más largo que la contiene) y lo juzga.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn montaje_inseguro_en(ruta: &Path, mountinfo: &str) -> Option<String> {
    let mut mejor: Option<(usize, &str, &str, &str)> = None;
    for linea in mountinfo.lines() {
        let Some((antes, despues)) = linea.split_once(" - ") else {
            continue;
        };
        let Some(punto) = antes.split(' ').nth(4) else {
            continue;
        };
        let mut d = despues.split(' ');
        let (Some(tipo), Some(origen)) = (d.next(), d.next()) else {
            continue;
        };
        let opciones = d.next().unwrap_or("");
        let punto_ruta = PathBuf::from(punto.replace("\\040", " ").replace("\\011", "\t"));
        if ruta.starts_with(&punto_ruta) {
            let largo = punto_ruta.as_os_str().len();
            if mejor.is_none_or(|m| largo > m.0) {
                mejor = Some((largo, tipo, origen, opciones));
            }
        }
    }
    let (_, tipo, origen, opciones) = mejor?;
    if !matches!(tipo, "cifs" | "smb3") {
        return None;
    }
    let cache = opciones
        .split(',')
        .find_map(|o| o.strip_prefix("cache="))
        .unwrap_or("strict");
    (cache != "none").then(|| {
        format!(
            "{origen} está montada por CIFS con cache={cache}: Linux mandaría ceros encima de lo \
             que FoxPro acaba de escribir. Montarla con cache=none (docs/LECCIONES.md, 20m)"
        )
    })
}

/// Tamaño del archivo según el sistema, pedido al servidor si es remoto.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn tamano_del_sistema(archivo: &File) -> std::io::Result<u64> {
    use nix::libc;
    use std::os::fd::AsRawFd;
    let mut st = std::mem::MaybeUninit::<libc::statx>::zeroed();
    // SAFETY: el descriptor es válido mientras viva `archivo`; la ruta vacía
    // con AT_EMPTY_PATH se refiere a él; `st` tiene el tamaño de `statx`.
    let r = unsafe {
        libc::statx(
            archivo.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_STATX_FORCE_SYNC,
            libc::STATX_SIZE,
            st.as_mut_ptr(),
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: statx devolvió 0, así que llenó la estructura.
    Ok(unsafe { st.assume_init() }.stx_size)
}

#[cfg(not(target_os = "linux"))]
fn tamano_del_sistema(archivo: &File) -> std::io::Result<u64> {
    Ok(archivo.metadata()?.len())
}

/// Bloqueo (o desbloqueo) de un rango sin esperar. `Ok(false)` si está
/// ocupado.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn bloquear_en_plataforma(
    archivo: &File,
    offset: u64,
    largo: u64,
    bloquear: bool,
) -> std::io::Result<bool> {
    use nix::errno::Errno;
    use nix::fcntl::{fcntl, FcntlArg};
    use nix::libc;
    let fuera = || std::io::Error::other("rango de bloqueo fuera de los límites");
    let fl = libc::flock {
        l_type: (if bloquear {
            libc::F_WRLCK
        } else {
            libc::F_UNLCK
        }) as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: libc::off_t::try_from(offset).map_err(|_| fuera())?,
        l_len: libc::off_t::try_from(largo).map_err(|_| fuera())?,
        l_pid: 0,
    };
    loop {
        match fcntl(archivo, FcntlArg::F_OFD_SETLK(&fl)) {
            Ok(_) => return Ok(true),
            Err(Errno::EINTR) => continue,
            Err(Errno::EAGAIN | Errno::EACCES) if bloquear => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Otros Unix, sin OFD: bloqueos POSIX, que el proceso pierde si cierra
/// cualquier otra apertura del archivo. El motor mantiene abiertas las suyas
/// mientras escribe.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn bloquear_en_plataforma(
    archivo: &File,
    offset: u64,
    largo: u64,
    bloquear: bool,
) -> std::io::Result<bool> {
    use nix::errno::Errno;
    use nix::fcntl::{fcntl, FcntlArg};
    use nix::libc;
    let fuera = || std::io::Error::other("rango de bloqueo fuera de los límites");
    let fl = libc::flock {
        l_type: (if bloquear {
            libc::F_WRLCK
        } else {
            libc::F_UNLCK
        }) as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: libc::off_t::try_from(offset).map_err(|_| fuera())?,
        l_len: libc::off_t::try_from(largo).map_err(|_| fuera())?,
        l_pid: 0,
    };
    loop {
        match fcntl(archivo, FcntlArg::F_SETLK(&fl)) {
            Ok(_) => return Ok(true),
            Err(Errno::EINTR) => continue,
            Err(Errno::EAGAIN | Errno::EACCES) if bloquear => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn bloquear_en_plataforma(
    archivo: &File,
    offset: u64,
    largo: u64,
    bloquear: bool,
) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
    let mut ov = OVERLAPPED {
        Anonymous: OVERLAPPED_0 {
            Anonymous: OVERLAPPED_0_0 {
                Offset: offset as u32,
                OffsetHigh: (offset >> 32) as u32,
            },
        },
        ..Default::default()
    };
    let (bajo, alto) = (largo as u32, (largo >> 32) as u32);
    let h = archivo.as_raw_handle();
    // SAFETY: `h` es el handle de `archivo`, válido durante la llamada; el
    // archivo se abrió sin FILE_FLAG_OVERLAPPED, así que la llamada es
    // síncrona y `ov` no se usa después de volver.
    let ok = unsafe {
        if bloquear {
            LockFileEx(
                h,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                bajo,
                alto,
                &mut ov,
            )
        } else {
            UnlockFileEx(h, 0, bajo, alto, &mut ov)
        }
    };
    if ok != 0 {
        return Ok(true);
    }
    let e = std::io::Error::last_os_error();
    let ocupado = matches!(
        e.raw_os_error().map(|c| c as u32),
        Some(ERROR_LOCK_VIOLATION) | Some(ERROR_SHARING_VIOLATION)
    );
    if bloquear && ocupado {
        Ok(false)
    } else {
        Err(e)
    }
}

#[cfg(unix)]
fn leer_en_plataforma(archivo: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match archivo.read_at(buf, offset) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

#[cfg(windows)]
fn leer_en_plataforma(archivo: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    // seek_read mueve el cursor del handle; no importa porque el motor nunca
    // usa el cursor implícito, solo offsets explícitos.
    loop {
        match archivo.seek_read(buf, offset) {
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            r => return r,
        }
    }
}

/// Busca `nombre` dentro de `carpeta` sin distinguir mayúsculas.
///
/// Devuelve la ruta con el nombre **tal como aparece en el listado**. Si el
/// nombre exacto existe, gana. Si hay varias variantes que solo difieren en
/// mayúsculas y ninguna es exacta, es [`Error::Ambiguo`].
pub fn resolver_nombre(carpeta: &Path, nombre: &str) -> Resultado<Option<PathBuf>> {
    let entradas = std::fs::read_dir(carpeta).map_err(|e| Error::de_es(carpeta, e))?;
    let mut candidatos = Vec::new();
    for entrada in entradas {
        let entrada = entrada.map_err(|e| Error::de_es(carpeta, e))?;
        let nombre_entrada = entrada.file_name();
        let Some(texto) = nombre_entrada.to_str() else {
            continue;
        };
        if texto == nombre {
            return Ok(Some(entrada.path()));
        }
        if texto.eq_ignore_ascii_case(nombre) {
            candidatos.push(texto.to_string());
        }
    }
    match candidatos.len() {
        0 => Ok(None),
        1 => Ok(Some(carpeta.join(&candidatos[0]))),
        _ => {
            candidatos.sort();
            Err(Error::Ambiguo {
                carpeta: carpeta.to_path_buf(),
                nombre: nombre.to_string(),
                candidatos,
            })
        }
    }
}

/// Busca el archivo hermano de `ruta` con otra extensión (p. ej. el `.fpt` o
/// el `.cdx` de una tabla), sin distinguir mayúsculas.
pub fn resolver_hermano(ruta: &Path, extension: &str) -> Resultado<Option<PathBuf>> {
    let carpeta = match ruta.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let Some(base) = ruta.file_stem().and_then(|s| s.to_str()) else {
        return Ok(None);
    };
    resolver_nombre(carpeta, &format!("{base}.{extension}"))
}

#[cfg(test)]
mod pruebas_montaje {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
90 22 0:60 / /mnt/sistemas rw,relatime shared:50 - cifs //10.253.2.30/Sistemas rw,vers=3.1.1,cache=strict,username=x
91 22 0:61 / /mnt/sistemas_nc rw,relatime shared:51 - cifs //10.253.2.30/Sistemas rw,vers=3.1.1,cache=none,username=x
";

    #[test]
    fn cifs_con_cache_no_sirve_para_escribir() {
        let m = montaje_inseguro_en(Path::new("/mnt/sistemas/SoporteTi/a.dbf"), MOUNTINFO);
        assert!(m.is_some_and(|m| m.contains("cache=strict")));
        assert_eq!(
            montaje_inseguro_en(Path::new("/mnt/sistemas_nc/SoporteTi/a.dbf"), MOUNTINFO),
            None
        );
        assert_eq!(
            montaje_inseguro_en(Path::new("/home/x/a.dbf"), MOUNTINFO),
            None
        );
    }
}
