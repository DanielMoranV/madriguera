//! Registro de peticiones y avisos: stderr, o un archivo si se configura
//! `registro` (necesario como servicio de Windows, que no tiene consola).
//!
//! Cada línea lleva la fecha y hora local. El archivo se rota al pasar de
//! 10 MiB: el anterior queda como `<archivo>.1`.

use std::fmt::Display;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAXIMO: u64 = 10 * 1024 * 1024;

struct Archivo {
    ruta: PathBuf,
    archivo: File,
    tamano: u64,
}

static DESTINO: OnceLock<Mutex<Archivo>> = OnceLock::new();

fn abrir(ruta: &Path) -> std::io::Result<Archivo> {
    let archivo = OpenOptions::new().create(true).append(true).open(ruta)?;
    let tamano = archivo.metadata()?.len();
    Ok(Archivo {
        ruta: ruta.to_path_buf(),
        archivo,
        tamano,
    })
}

/// Escribe en `ruta` desde ahora. Sin llamarla, se escribe en stderr.
pub fn a_archivo(ruta: &Path) -> Result<(), String> {
    let a = abrir(ruta).map_err(|e| format!("no se pudo abrir {}: {e}", ruta.display()))?;
    DESTINO
        .set(Mutex::new(a))
        .map_err(|_| "el registro ya estaba iniciado".to_string())
}

/// Una línea con fecha y hora.
pub fn escribir(texto: impl Display) {
    let linea = format!(
        "{} {texto}\n",
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    let Some(destino) = DESTINO.get() else {
        eprint!("{linea}");
        return;
    };
    destino
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .escribir(&linea, MAXIMO);
}

impl Archivo {
    fn escribir(&mut self, linea: &str, maximo: u64) {
        if self.tamano > 0 && self.tamano + linea.len() as u64 > maximo {
            let mut vieja = self.ruta.clone().into_os_string();
            vieja.push(".1");
            // En Windows, rename no reemplaza un archivo existente.
            let _ = std::fs::remove_file(&vieja);
            let _ = std::fs::rename(&self.ruta, &vieja);
            if let Ok(nuevo) = abrir(&self.ruta.clone()) {
                *self = nuevo;
            }
        }
        if self.archivo.write_all(linea.as_bytes()).is_ok() {
            self.tamano += linea.len() as u64;
        }
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn rota_al_pasar_del_maximo() {
        let dir = tempfile::tempdir().unwrap();
        let ruta = dir.path().join("s.log");
        let mut a = abrir(&ruta).unwrap();
        for i in 0..5 {
            a.escribir(&format!("linea {i}\n"), 20);
        }
        // 8 bytes por línea: caben dos por archivo.
        let actual = std::fs::read_to_string(&ruta).unwrap();
        let vieja = std::fs::read_to_string(dir.path().join("s.log.1")).unwrap();
        assert_eq!(actual, "linea 4\n");
        assert_eq!(vieja, "linea 2\nlinea 3\n");
    }
}
