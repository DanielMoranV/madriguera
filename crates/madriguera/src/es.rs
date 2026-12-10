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
        let meta = self
            .archivo
            .metadata()
            .map_err(|e| Error::de_es(&self.ruta, e))?;
        Ok(Firma {
            tamano: meta.len(),
            modificado: meta.modified().ok(),
        })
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

    /// Escribe todos los bytes en `offset`.
    pub fn escribir_en(&self, offset: u64, bytes: &[u8]) -> Resultado<()> {
        let mut total = 0;
        while total < bytes.len() {
            let n = escribir_en_plataforma(&self.archivo, &bytes[total..], offset + total as u64)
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

    /// Lleva a disco lo escrito (`fsync` de los datos). Es lo que ordena las
    /// escrituras: ver `docs/LECCIONES.md`, 17.
    pub fn sincronizar(&self) -> Resultado<()> {
        self.archivo
            .sync_data()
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
        let meta = self
            .archivo
            .metadata()
            .map_err(|e| Error::de_es(&self.ruta, e))?;
        Ok(Firma {
            tamano: meta.len(),
            modificado: meta.modified().ok(),
        })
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
