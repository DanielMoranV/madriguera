//! Archivos memo: `.fpt` (FoxPro) y `.dbt` (dBase III).
//!
//! FPT:
//!
//! ```text
//! cabecera (512 bytes):
//!   0..3  siguiente bloque libre (u32 BE)
//!   6..7  tamaño de bloque (u16 BE)
//! cada memo, al inicio de su bloque:
//!   0..3  tipo (u32 BE): 0 imagen/binario, 1 texto, 2 objeto
//!   4..7  longitud (u32 BE)
//!   8..   datos
//! ```
//!
//! DBT de dBase III: bloques de 512 bytes; el texto termina en `0x1A`.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crate::error::Resultado;
use crate::es::{Archivo, Origen};

/// Tamaño de la cabecera de un FPT: los bloques de datos empiezan después.
pub const CABECERA_FPT: u64 = 512;

/// Tipo de bloque FPT de un memo de texto (`M`). VFP usa 1 también para los
/// memos `NOCPTRANS`.
pub const TIPO_FPT_TEXTO: u32 = 1;

/// Bloques que ocupa un memo FPT de `largo` bytes de datos (más los 8 de su
/// cabecera).
pub fn bloques_fpt(largo: usize, tamano_bloque: u32) -> u64 {
    (8 + largo as u64).div_ceil(u64::from(tamano_bloque))
}

/// Bytes de un memo FPT listos para escribir: cabecera (tipo y largo en
/// big-endian), datos y ceros hasta completar el último bloque.
pub fn bloque_fpt(tipo: u32, datos: &[u8], tamano_bloque: u32) -> Vec<u8> {
    let total = bloques_fpt(datos.len(), tamano_bloque) * u64::from(tamano_bloque);
    let mut v = Vec::with_capacity(total as usize);
    v.extend_from_slice(&tipo.to_be_bytes());
    v.extend_from_slice(&(datos.len() as u32).to_be_bytes());
    v.extend_from_slice(datos);
    v.resize(total as usize, 0);
    v
}

/// Límite por omisión del tamaño de un memo. Un largo mayor casi siempre
/// indica un puntero dañado, no un memo real.
pub const LIMITE_MEMO_POR_OMISION: usize = 16 * 1024 * 1024;

/// Tipo de contenido de un memo FPT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TipoMemo {
    Binario,
    Texto,
    Objeto,
    Otro(u32),
}

/// Contenido leído de un memo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memo {
    pub tipo: TipoMemo,
    pub datos: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatoMemo {
    Fpt,
    Dbt,
}

/// Archivo memo abierto.
pub struct ArchivoMemo {
    origen: Arc<dyn Origen>,
    pub formato: FormatoMemo,
    pub tamano_bloque: u32,
    pub limite: usize,
    /// Problemas no fatales de la cabecera.
    pub anomalias: Vec<String>,
    /// Último tamaño conocido; se refresca solo si un puntero lo sobrepasa,
    /// para no consultar el sistema de archivos (un viaje de red) por memo.
    tamano_conocido: AtomicU64,
}

impl std::fmt::Debug for ArchivoMemo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchivoMemo")
            .field("ruta", &self.origen.ruta())
            .field("formato", &self.formato)
            .field("tamano_bloque", &self.tamano_bloque)
            .finish()
    }
}

/// Resultado de buscar un memo por número de bloque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LecturaMemo {
    Vacio,
    Contenido(Memo),
    /// Puntero o cabecera de bloque dañados.
    Invalido(String),
}

impl ArchivoMemo {
    /// Abre un memo desde una ruta; el formato se deduce de la extensión.
    pub fn abrir(ruta: &Path) -> Resultado<Self> {
        let formato = match ruta
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref()
        {
            Some("dbt") => FormatoMemo::Dbt,
            _ => FormatoMemo::Fpt,
        };
        Self::desde_origen(Arc::new(Archivo::abrir(ruta)?), formato)
    }

    pub fn desde_origen(origen: Arc<dyn Origen>, formato: FormatoMemo) -> Resultado<Self> {
        let mut anomalias = Vec::new();
        let tamano_bloque = match formato {
            FormatoMemo::Fpt => {
                let mut cab = [0u8; 8];
                origen.leer_exacto(0, &mut cab)?;
                let tam = u16::from_be_bytes([cab[6], cab[7]]) as u32;
                if tam == 0 {
                    // El lector Python en producción usa 64 en este caso.
                    // PENDIENTE DE VERIFICAR: la documentación de VFP indica
                    // que SET BLOCKSIZE TO 0 equivale a bloques de 1 byte.
                    anomalias.push("tamaño de bloque 0 en la cabecera; se asume 64".into());
                    64
                } else {
                    tam
                }
            }
            FormatoMemo::Dbt => 512,
        };
        let tamano = origen.firma()?.tamano;
        Ok(Self {
            origen,
            formato,
            tamano_bloque,
            limite: LIMITE_MEMO_POR_OMISION,
            anomalias,
            tamano_conocido: AtomicU64::new(tamano),
        })
    }

    pub fn ruta(&self) -> &Path {
        self.origen.ruta()
    }

    /// Lee el memo que empieza en `bloque`. El bloque 0 significa «sin memo».
    pub fn leer(&self, bloque: u32) -> Resultado<LecturaMemo> {
        if bloque == 0 {
            return Ok(LecturaMemo::Vacio);
        }
        let offset = bloque as u64 * self.tamano_bloque as u64;
        let tamano = self.tamano_actual(offset + 8)?;
        if offset >= tamano {
            return Ok(LecturaMemo::Invalido(format!(
                "el bloque {bloque} (offset {offset}) está fuera del archivo ({tamano} bytes)"
            )));
        }
        match self.formato {
            FormatoMemo::Fpt => self.leer_fpt(bloque, offset, tamano),
            FormatoMemo::Dbt => self.leer_dbt(offset, tamano),
        }
    }

    /// Tamaño del archivo, refrescado solo si `hasta` lo sobrepasa.
    fn tamano_actual(&self, hasta: u64) -> Resultado<u64> {
        let conocido = self.tamano_conocido.load(Ordering::Relaxed);
        if hasta <= conocido {
            return Ok(conocido);
        }
        let nuevo = self.origen.firma()?.tamano;
        self.tamano_conocido.store(nuevo, Ordering::Relaxed);
        Ok(nuevo)
    }

    fn leer_fpt(&self, bloque: u32, offset: u64, tamano: u64) -> Resultado<LecturaMemo> {
        let mut cab = [0u8; 8];
        if self.origen.leer_en(offset, &mut cab)? != 8 {
            return Ok(LecturaMemo::Invalido(format!(
                "cabecera del bloque {bloque} incompleta"
            )));
        }
        let tipo = match u32::from_be_bytes([cab[0], cab[1], cab[2], cab[3]]) {
            0 => TipoMemo::Binario,
            1 => TipoMemo::Texto,
            2 => TipoMemo::Objeto,
            otro => TipoMemo::Otro(otro),
        };
        let largo = u32::from_be_bytes([cab[4], cab[5], cab[6], cab[7]]) as usize;
        let tamano = self
            .tamano_actual(offset + 8 + largo as u64)
            .unwrap_or(tamano);
        if largo > self.limite {
            return Ok(LecturaMemo::Invalido(format!(
                "el bloque {bloque} declara {largo} bytes, más que el límite de {}",
                self.limite
            )));
        }
        if offset + 8 + largo as u64 > tamano {
            return Ok(LecturaMemo::Invalido(format!(
                "el bloque {bloque} declara {largo} bytes y sobrepasa el final del archivo"
            )));
        }
        let mut datos = vec![0u8; largo];
        self.origen.leer_exacto(offset + 8, &mut datos)?;
        Ok(LecturaMemo::Contenido(Memo { tipo, datos }))
    }

    fn leer_dbt(&self, offset: u64, tamano: u64) -> Resultado<LecturaMemo> {
        let mut datos = Vec::new();
        let mut pos = offset;
        let mut trozo = vec![0u8; 512];
        while pos < tamano {
            let n = self.origen.leer_en(pos, &mut trozo)?;
            if n == 0 {
                break;
            }
            if let Some(fin) = trozo[..n].iter().position(|&b| b == 0x1A) {
                datos.extend_from_slice(&trozo[..fin]);
                return Ok(LecturaMemo::Contenido(Memo {
                    tipo: TipoMemo::Texto,
                    datos,
                }));
            }
            datos.extend_from_slice(&trozo[..n]);
            if datos.len() > self.limite {
                return Ok(LecturaMemo::Invalido(
                    "memo DBT sin terminador dentro del límite".into(),
                ));
            }
            pos += n as u64;
        }
        Ok(LecturaMemo::Contenido(Memo {
            tipo: TipoMemo::Texto,
            datos,
        }))
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn bloques_de_un_memo() {
        assert_eq!(bloques_fpt(0, 64), 1);
        assert_eq!(bloques_fpt(56, 64), 1);
        assert_eq!(bloques_fpt(57, 64), 2);
        let b = bloque_fpt(TIPO_FPT_TEXTO, b"hola", 64);
        assert_eq!(b.len(), 64);
        assert_eq!(&b[..12], &[0, 0, 0, 1, 0, 0, 0, 4, b'h', b'o', b'l', b'a']);
        assert!(b[12..].iter().all(|&x| x == 0));
    }
}
