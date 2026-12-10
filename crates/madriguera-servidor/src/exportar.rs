//! Exportación de una tabla completa (o un tramo) en streaming: JSONL, CSV
//! o Arrow IPC, sin el límite de `max_registros`.
//!
//! Un hilo de bloqueo lee la tabla y manda trozos de unos 64 KiB por un
//! canal acotado: si el cliente lee despacio, la lectura espera; si se
//! desconecta, se detiene. Un error a mitad de camino corta la respuesta,
//! así que el cliente ve una transferencia incompleta, no un archivo
//! truncado que parezca bueno.

use std::io::{self, Write};
use std::sync::Arc;

use arrow_ipc::writer::StreamWriter;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::Extension;
use madriguera::arrow::{Invalidos, Lotes, Numericos, OpcionesArrow};
use madriguera::Tabla;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::api::{booleano, permitir, registro_json, seleccion, Cli, Res};
use crate::error::ErrorApi;
use crate::estado::Estado;
use crate::vista::Vista;

const TROZO: usize = 64 * 1024;
const LOTE_ARROW: usize = 8192;

#[derive(Clone, Copy)]
enum Formato {
    Jsonl,
    Csv,
    Arrow,
}

impl Formato {
    fn tipo(self) -> &'static str {
        match self {
            Formato::Jsonl => "application/x-ndjson",
            Formato::Csv => "text/csv; charset=utf-8",
            Formato::Arrow => "application/vnd.apache.arrow.stream",
        }
    }
    fn extension(self) -> &'static str {
        match self {
            Formato::Jsonl => "jsonl",
            Formato::Csv => "csv",
            Formato::Arrow => "arrows",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParamsExportar {
    formato: Option<String>,
    desde: Option<u32>,
    limite: Option<u64>,
    #[serde(default, deserialize_with = "booleano")]
    sin_borrados: bool,
    campos: Option<String>,
    /// Solo Arrow: `decimal` (por omisión) o `float`.
    numericos: Option<String>,
}

pub(crate) async fn exportar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Query(p): Query<ParamsExportar>,
) -> Res<Response> {
    permitir(&estado, &cliente, &fuente)?;
    let formato = match p.formato.as_deref().unwrap_or("jsonl") {
        "jsonl" | "ndjson" => Formato::Jsonl,
        "csv" => Formato::Csv,
        "arrow" => Formato::Arrow,
        otro => {
            return Err(ErrorApi::peticion(format!(
                "formato {otro:?}: usar jsonl, csv o arrow"
            )))
        }
    };
    let numericos = match p.numericos.as_deref().unwrap_or("decimal") {
        "decimal" => Numericos::Decimal,
        "float" => Numericos::Float,
        otro => {
            return Err(ErrorApi::peticion(format!(
                "numericos {otro:?}: usar decimal o float"
            )))
        }
    };
    if p.limite == Some(0) {
        return Err(ErrorApi::peticion("limite debe ser mayor que 0"));
    }

    let (t, permiso) = estado.tabla_con_permiso(&fuente, &tabla).await?;
    let v = Vista::nueva(&cliente, &fuente, &t);
    let sel = seleccion(&t, &v, p.campos.as_deref())?;
    let nombre: String = t
        .ruta()
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        .collect();

    let (tx, rx) = mpsc::channel::<io::Result<Bytes>>(8);
    let trabajo = Trabajo {
        tabla: t,
        sel,
        desde: p.desde.unwrap_or(1).max(1),
        limite: p.limite,
        sin_borrados: p.sin_borrados,
        numericos,
    };
    let etiqueta = format!("{fuente}/{nombre}");
    tokio::task::spawn_blocking(move || {
        let _permiso = permiso;
        let mut salida = Salida {
            tx: tx.clone(),
            buf: Vec::with_capacity(TROZO),
        };
        let r = match formato {
            Formato::Jsonl => trabajo.jsonl(&mut salida),
            Formato::Csv => trabajo.csv(&mut salida),
            Formato::Arrow => trabajo.arrow(salida),
        };
        if let Err(e) = r {
            if e.kind() != io::ErrorKind::BrokenPipe {
                eprintln!(
                    "{} exportación de {etiqueta} interrumpida: {e}",
                    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
                );
                let _ = tx.blocking_send(Err(e));
            }
        }
    });

    Ok((
        [
            (header::CONTENT_TYPE, formato.tipo().to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!(
                    "attachment; filename=\"{}.{}\"",
                    if nombre.is_empty() { "tabla" } else { &nombre },
                    formato.extension()
                ),
            ),
        ],
        Body::from_stream(ReceiverStream::new(rx)),
    )
        .into_response())
}

/// Escritor que manda trozos al canal de la respuesta.
struct Salida {
    tx: mpsc::Sender<io::Result<Bytes>>,
    buf: Vec<u8>,
}

impl Salida {
    fn enviar(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let trozo = Bytes::from(std::mem::replace(&mut self.buf, Vec::with_capacity(TROZO)));
        self.tx
            .blocking_send(Ok(trozo))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "el cliente se desconectó"))
    }
}

impl Write for Salida {
    fn write(&mut self, datos: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(datos);
        if self.buf.len() >= TROZO {
            self.enviar()?;
        }
        Ok(datos.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.enviar()
    }
}

struct Trabajo {
    tabla: Arc<Tabla>,
    sel: Option<Vec<usize>>,
    desde: u32,
    limite: Option<u64>,
    sin_borrados: bool,
    numericos: Numericos,
}

impl Trabajo {
    /// Recorre los registros pedidos.
    fn cada(&self, mut f: impl FnMut(&madriguera::Registro) -> io::Result<()>) -> io::Result<()> {
        let mut recorrido = self.tabla.recorrer().desde(self.desde);
        if self.sin_borrados {
            recorrido = recorrido.sin_borrados();
        }
        let limite = self.limite.map_or(usize::MAX, |l| l as usize);
        for r in recorrido.take(limite) {
            f(&r.map_err(io::Error::other)?)?;
        }
        Ok(())
    }

    fn jsonl(&self, salida: &mut Salida) -> io::Result<()> {
        let t = &self.tabla;
        self.cada(|r| {
            serde_json::to_writer(&mut *salida, &registro_json(t, r, self.sel.as_deref()))?;
            salida.write_all(b"\n")
        })?;
        salida.flush()
    }

    /// Una fila de cabecera; `_recno` y `_deleted` primero, como en JSON.
    /// Nulos y valores no decodificables quedan vacíos.
    fn csv(&self, salida: &mut Salida) -> io::Result<()> {
        let t = &self.tabla;
        let campos = t.esquema().campos();
        let indices: Vec<usize> = match &self.sel {
            Some(s) => s.clone(),
            None => (0..campos.len()).collect(),
        };
        let mut linea = Vec::with_capacity(256);
        linea.extend_from_slice(b"_recno,_deleted");
        for &i in &indices {
            linea.push(b',');
            celda(&campos[i].nombre, &mut linea);
        }
        linea.extend_from_slice(b"\r\n");
        salida.write_all(&linea)?;
        self.cada(|r| {
            linea.clear();
            linea.extend_from_slice(r.numero.to_string().as_bytes());
            linea.extend_from_slice(if r.borrado { b",true" } else { b",false" });
            for &i in &indices {
                linea.push(b',');
                let v = r
                    .valores
                    .get(i)
                    .map(|v| serde_json::to_value(v).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null);
                match v {
                    Value::String(s) => celda(&s, &mut linea),
                    Value::Bool(b) => linea.extend_from_slice(if b { b"true" } else { b"false" }),
                    Value::Number(n) => linea.extend_from_slice(n.to_string().as_bytes()),
                    _ => {}
                }
            }
            linea.extend_from_slice(b"\r\n");
            salida.write_all(&linea)
        })?;
        salida.flush()
    }

    fn arrow(&self, salida: Salida) -> io::Result<()> {
        let op = OpcionesArrow::nuevas(
            &self.tabla,
            self.sel.as_deref(),
            self.numericos,
            Invalidos::Nulo,
            LOTE_ARROW,
        );
        let esquema = op.esquema();
        let mut w = StreamWriter::try_new(salida, &esquema).map_err(io::Error::other)?;
        let lotes = Lotes::secuencial(
            Arc::clone(&self.tabla),
            op,
            self.desde,
            self.limite,
            self.sin_borrados,
        );
        for lote in lotes {
            w.write(&lote.map_err(io::Error::other)?)
                .map_err(arrow_a_io)?;
        }
        w.finish().map_err(arrow_a_io)?;
        w.into_inner().map_err(arrow_a_io)?.flush()
    }
}

/// Conserva el «cliente desconectado» que viene del escritor.
fn arrow_a_io(e: madriguera::arrow::arrow_schema::ArrowError) -> io::Error {
    match e {
        madriguera::arrow::arrow_schema::ArrowError::IoError(_, e) => e,
        otro => io::Error::other(otro),
    }
}

/// Celda CSV (RFC 4180): entre comillas si hace falta.
fn celda(texto: &str, linea: &mut Vec<u8>) {
    if texto.contains([',', '"', '\n', '\r']) {
        linea.push(b'"');
        linea.extend_from_slice(texto.replace('"', "\"\"").as_bytes());
        linea.push(b'"');
    } else {
        linea.extend_from_slice(texto.as_bytes());
    }
}
