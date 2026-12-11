//! Bloqueos compatibles con VFP 9 (`docs/LECCIONES.md`, 20j).
//!
//! VFP no bloquea los bytes de los datos sino un byte "virtual" por objeto,
//! siempre en exclusiva:
//!
//! | qué | archivo | byte |
//! |---|---|---|
//! | registro `n` | DBF | `0x7FFFFFFE - n` |
//! | cabecera (altas) | DBF | `0x7FFFFFFE` |
//! | índice | CDX | `0x7FFFFFFE` |
//! | memos | FPT | `0x40000000` |
//!
//! `FLOCK()` cubre un rango que termina en el de la cabecera e incluye los de
//! los registros, así que choca con todos ellos sin tratarlo aparte.
//!
//! El motor pide todos los que necesita una operación a la vez: si alguno
//! está ocupado, suelta los que tenía y lo vuelve a intentar hasta agotar la
//! espera. Así nunca retiene un bloqueo mientras espera otro, y no puede
//! quedar en espera cruzada con FoxPro.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::{Error, Resultado};
use crate::es::{ArchivoEscritura, Origen};

/// Byte de la cabecera del DBF, y del CDX.
pub const BYTE_CABECERA: u64 = 0x7FFF_FFFE;
/// Byte del índice CDX.
pub const BYTE_INDICE: u64 = 0x7FFF_FFFE;
/// Byte del archivo memo FPT.
pub const BYTE_MEMO: u64 = 0x4000_0000;

/// Byte que bloquea el registro `numero` (1 en adelante).
pub fn byte_registro(numero: u32) -> u64 {
    BYTE_CABECERA - u64::from(numero)
}

/// Espera por omisión antes de rendirse ante un bloqueo ajeno.
pub const ESPERA_POR_OMISION: Duration = Duration::from_secs(3);

/// Un byte que hay que bloquear, y qué es (para el mensaje de error).
pub(crate) struct Pedido {
    pub archivo: Arc<ArchivoEscritura>,
    pub byte: u64,
    pub que: String,
}

/// Bloqueos tomados; se sueltan al salir de ámbito.
pub(crate) struct Bloqueos {
    tomados: Vec<(Arc<ArchivoEscritura>, u64)>,
}

impl Drop for Bloqueos {
    fn drop(&mut self) {
        for (archivo, byte) in self.tomados.drain(..).rev() {
            // Si falla, el sistema lo suelta al cerrar el archivo.
            let _ = archivo.desbloquear(byte, 1);
        }
    }
}

/// Toma todos los bloqueos o ninguno, reintentando hasta `espera`.
pub(crate) fn tomar(pedidos: &[Pedido], espera: Duration) -> Resultado<Bloqueos> {
    let inicio = Instant::now();
    let mut pausa = Duration::from_millis(10);
    loop {
        let mut b = Bloqueos {
            tomados: Vec::with_capacity(pedidos.len()),
        };
        let mut ocupado: Option<(PathBuf, &str)> = None;
        for p in pedidos {
            if p.archivo.intentar_bloquear(p.byte, 1)? {
                b.tomados.push((Arc::clone(&p.archivo), p.byte));
            } else {
                ocupado = Some((p.archivo.ruta().to_path_buf(), &p.que));
                break;
            }
        }
        let Some((ruta, que)) = ocupado else {
            return Ok(b);
        };
        drop(b);
        if inicio.elapsed() >= espera {
            return Err(Error::Bloqueado {
                ruta,
                que: que.to_string(),
            });
        }
        std::thread::sleep(pausa.min(espera.saturating_sub(inicio.elapsed())));
        pausa = (pausa * 2).min(Duration::from_millis(200));
    }
}
