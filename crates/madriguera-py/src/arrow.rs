//! Lectura en Arrow, entregada a Python por la interfaz PyCapsule
//! (`__arrow_c_stream__`), que aceptan pyarrow, Polars y DuckDB.

use std::sync::{Arc, Mutex};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Date32Builder, Decimal128Builder, Float64Builder, Int32Builder,
    LargeBinaryBuilder, LargeStringBuilder, StringBuilder, TimestampMillisecondBuilder,
    UInt32Builder,
};
use arrow_array::ffi_stream::FFI_ArrowArrayStream;
use arrow_array::{ArrayRef, RecordBatch, RecordBatchReader};
use arrow_schema::ffi::FFI_ArrowSchema;
use arrow_schema::{ArrowError, DataType, Field, Schema, SchemaRef, TimeUnit};
use chrono::NaiveDate;
use madriguera::dbf::{Campo, Registro, TipoCampo};
use madriguera::{Tabla, Valor};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyCapsule;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

use crate::MadrigueraError;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Numericos {
    Decimal,
    Float,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Invalidos {
    Nulo,
    Error,
}

/// Columnas y tipos de salida, resueltos al crear el lector.
pub struct OpcionesArrow {
    /// Índices en `Esquema::campos()` de las columnas elegidas.
    columnas: Vec<usize>,
    campos: Vec<Campo>,
    invalidos: Invalidos,
    lote: usize,
    esquema: SchemaRef,
}

impl OpcionesArrow {
    pub fn nuevas(
        t: &Tabla,
        columnas: Option<Vec<String>>,
        numericos: &str,
        invalidos: &str,
        lote: usize,
    ) -> PyResult<Self> {
        let numericos = match numericos {
            "decimal" => Numericos::Decimal,
            "float" => Numericos::Float,
            otro => {
                return Err(PyValueError::new_err(format!(
                    "numericos {otro:?}: usar \"decimal\" o \"float\""
                )))
            }
        };
        let invalidos = match invalidos {
            "nulo" => Invalidos::Nulo,
            "error" => Invalidos::Error,
            otro => {
                return Err(PyValueError::new_err(format!(
                    "invalidos {otro:?}: usar \"nulo\" o \"error\""
                )))
            }
        };
        if lote == 0 {
            return Err(PyValueError::new_err("lote debe ser mayor que 0"));
        }
        let todos = t.esquema().campos();
        let columnas: Vec<usize> = match columnas {
            None => (0..todos.len()).collect(),
            Some(nombres) => nombres
                .iter()
                .map(|n| {
                    todos
                        .iter()
                        .position(|c| c.nombre.eq_ignore_ascii_case(n))
                        .ok_or_else(|| PyValueError::new_err(format!("no existe el campo {n}")))
                })
                .collect::<PyResult<_>>()?,
        };
        let campos: Vec<Campo> = columnas.iter().map(|&i| todos[i].clone()).collect();
        let mut fields = vec![
            Field::new("_recno", DataType::UInt32, false),
            Field::new("_deleted", DataType::Boolean, false),
        ];
        for c in &campos {
            fields.push(Field::new(&c.nombre, tipo_arrow(c, numericos), true));
        }
        Ok(Self {
            columnas,
            campos,
            invalidos,
            lote,
            esquema: Arc::new(Schema::new(fields)),
        })
    }
}

/// Precisión y escala de un campo N/F: la longitud incluye el signo y el
/// punto, así que siempre alcanza.
fn precision(c: &Campo) -> (u8, i8) {
    let escala = c.decimales.min(37);
    let p = (c.longitud as u8).clamp(escala + 1, 38);
    (p, escala as i8)
}

fn tipo_arrow(c: &Campo, numericos: Numericos) -> DataType {
    let binario = c.es_binario();
    match c.tipo {
        TipoCampo::Caracter | TipoCampo::Varchar if !binario => DataType::Utf8,
        TipoCampo::Caracter | TipoCampo::Varchar | TipoCampo::Varbinary => DataType::Binary,
        TipoCampo::Numerico | TipoCampo::Flotante => match numericos {
            Numericos::Decimal => {
                let (p, s) = precision(c);
                DataType::Decimal128(p, s)
            }
            Numericos::Float => DataType::Float64,
        },
        TipoCampo::Moneda => match numericos {
            Numericos::Decimal => DataType::Decimal128(19, 4),
            Numericos::Float => DataType::Float64,
        },
        TipoCampo::Entero => DataType::Int32,
        TipoCampo::Doble => DataType::Float64,
        TipoCampo::Fecha => DataType::Date32,
        TipoCampo::FechaHora => DataType::Timestamp(TimeUnit::Millisecond, None),
        TipoCampo::Logico => DataType::Boolean,
        TipoCampo::Memo if !binario => DataType::LargeUtf8,
        TipoCampo::Memo | TipoCampo::General | TipoCampo::Blob => DataType::LargeBinary,
        TipoCampo::NullFlags | TipoCampo::Desconocido(_) => DataType::Binary,
    }
}

enum Columna {
    Texto(StringBuilder),
    TextoLargo(LargeStringBuilder),
    Binario(BinaryBuilder),
    BinarioLargo(LargeBinaryBuilder),
    Decimal(Decimal128Builder, u32),
    Doble(Float64Builder),
    Entero(Int32Builder),
    Fecha(Date32Builder),
    FechaHora(TimestampMillisecondBuilder),
    Logico(BooleanBuilder),
}

const EPOCA: NaiveDate = match NaiveDate::from_ymd_opt(1970, 1, 1) {
    Some(f) => f,
    None => panic!("fecha de época"),
};

impl Columna {
    fn nueva(tipo: &DataType, capacidad: usize) -> Result<Self, ArrowError> {
        Ok(match tipo {
            DataType::Utf8 => {
                Columna::Texto(StringBuilder::with_capacity(capacidad, capacidad * 8))
            }
            DataType::LargeUtf8 => Columna::TextoLargo(LargeStringBuilder::new()),
            DataType::Binary => Columna::Binario(BinaryBuilder::new()),
            DataType::LargeBinary => Columna::BinarioLargo(LargeBinaryBuilder::new()),
            DataType::Decimal128(p, s) => Columna::Decimal(
                Decimal128Builder::with_capacity(capacidad).with_precision_and_scale(*p, *s)?,
                *s as u32,
            ),
            DataType::Float64 => Columna::Doble(Float64Builder::with_capacity(capacidad)),
            DataType::Int32 => Columna::Entero(Int32Builder::with_capacity(capacidad)),
            DataType::Date32 => Columna::Fecha(Date32Builder::with_capacity(capacidad)),
            DataType::Timestamp(TimeUnit::Millisecond, None) => {
                Columna::FechaHora(TimestampMillisecondBuilder::with_capacity(capacidad))
            }
            DataType::Boolean => Columna::Logico(BooleanBuilder::with_capacity(capacidad)),
            otro => {
                return Err(ArrowError::NotYetImplemented(format!(
                    "tipo de columna {otro}"
                )))
            }
        })
    }

    fn nulo(&mut self) {
        match self {
            Columna::Texto(b) => b.append_null(),
            Columna::TextoLargo(b) => b.append_null(),
            Columna::Binario(b) => b.append_null(),
            Columna::BinarioLargo(b) => b.append_null(),
            Columna::Decimal(b, _) => b.append_null(),
            Columna::Doble(b) => b.append_null(),
            Columna::Entero(b) => b.append_null(),
            Columna::Fecha(b) => b.append_null(),
            Columna::FechaHora(b) => b.append_null(),
            Columna::Logico(b) => b.append_null(),
        }
    }

    /// Añade un valor; si no se puede representar, devuelve el motivo y no
    /// añade nada.
    fn agregar(&mut self, v: &Valor) -> Result<(), String> {
        if let Valor::Invalido { motivo, .. } = v {
            return Err(motivo.clone());
        }
        if matches!(v, Valor::Nulo | Valor::Vacio) {
            self.nulo();
            return Ok(());
        }
        let numero = |v: &Valor| -> Option<Decimal> {
            match v {
                Valor::Numero(d) | Valor::Moneda(d) => Some(*d),
                Valor::Entero(i) => Some(Decimal::from(*i)),
                Valor::Doble(f) => Decimal::try_from(*f).ok(),
                _ => None,
            }
        };
        match (self, v) {
            (Columna::Texto(b), Valor::Texto(s)) => b.append_value(s),
            (Columna::TextoLargo(b), Valor::Texto(s)) => b.append_value(s),
            (Columna::Binario(b), Valor::Binario(x)) => b.append_value(x),
            (Columna::BinarioLargo(b), Valor::Binario(x)) => b.append_value(x),
            (Columna::Decimal(b, escala), v) => {
                let mut d = numero(v).ok_or("no es un número")?;
                d.rescale(*escala);
                if d.scale() != *escala {
                    return Err(format!("{d} no cabe con {escala} decimales"));
                }
                b.append_value(d.mantissa());
            }
            (Columna::Doble(b), Valor::Doble(f)) => b.append_value(*f),
            (Columna::Doble(b), v) => {
                let d = numero(v).ok_or("no es un número")?;
                b.append_value(d.to_f64().ok_or("número fuera de rango")?);
            }
            (Columna::Entero(b), Valor::Entero(i)) => b.append_value(*i),
            (Columna::Fecha(b), Valor::Fecha(f)) => {
                let dias = (*f - EPOCA).num_days();
                b.append_value(i32::try_from(dias).map_err(|_| "fecha fuera de rango")?);
            }
            (Columna::FechaHora(b), Valor::FechaHora(f)) => {
                b.append_value(f.and_utc().timestamp_millis())
            }
            (Columna::Logico(b), Valor::Logico(x)) => b.append_value(*x),
            (_, otro) => return Err(format!("valor inesperado para la columna: {otro:?}")),
        }
        Ok(())
    }

    fn terminar(self) -> ArrayRef {
        match self {
            Columna::Texto(mut b) => Arc::new(b.finish()),
            Columna::TextoLargo(mut b) => Arc::new(b.finish()),
            Columna::Binario(mut b) => Arc::new(b.finish()),
            Columna::BinarioLargo(mut b) => Arc::new(b.finish()),
            Columna::Decimal(mut b, _) => Arc::new(b.finish()),
            Columna::Doble(mut b) => Arc::new(b.finish()),
            Columna::Entero(mut b) => Arc::new(b.finish()),
            Columna::Fecha(mut b) => Arc::new(b.finish()),
            Columna::FechaHora(mut b) => Arc::new(b.finish()),
            Columna::Logico(mut b) => Arc::new(b.finish()),
        }
    }
}

/// Convierte registros decodificados en un `RecordBatch`.
fn construir_lote(op: &OpcionesArrow, registros: &[Registro]) -> Result<RecordBatch, ArrowError> {
    let n = registros.len();
    let mut recno = UInt32Builder::with_capacity(n);
    let mut borrado = BooleanBuilder::with_capacity(n);
    let mut columnas: Vec<Columna> = op.esquema.fields()[2..]
        .iter()
        .map(|f| Columna::nueva(f.data_type(), n))
        .collect::<Result<_, _>>()?;
    for r in registros {
        recno.append_value(r.numero);
        borrado.append_value(r.borrado);
        for ((col, &i), campo) in columnas.iter_mut().zip(&op.columnas).zip(&op.campos) {
            let valor = r.valores.get(i).unwrap_or(&Valor::Nulo);
            if let Err(motivo) = col.agregar(valor) {
                if op.invalidos == Invalidos::Error {
                    return Err(ArrowError::InvalidArgumentError(format!(
                        "registro {}, campo {}: {motivo}",
                        r.numero, campo.nombre
                    )));
                }
                col.nulo();
            }
        }
    }
    let mut arrays: Vec<ArrayRef> = vec![Arc::new(recno.finish()), Arc::new(borrado.finish())];
    arrays.extend(columnas.into_iter().map(Columna::terminar));
    RecordBatch::try_new(Arc::clone(&op.esquema), arrays)
}

enum Origen {
    Secuencial {
        siguiente: u32,
        restantes: Option<u64>,
        sin_borrados: bool,
        fin: bool,
    },
    Registros {
        registros: Arc<Vec<Registro>>,
        posicion: usize,
    },
}

/// Lector de lotes; implementa `RecordBatchReader` para la interfaz C.
struct Lotes {
    tabla: Arc<Tabla>,
    op: OpcionesArrow,
    origen: Origen,
}

impl Iterator for Lotes {
    type Item = Result<RecordBatch, ArrowError>;

    fn next(&mut self) -> Option<Self::Item> {
        let lote = self.op.lote;
        match &mut self.origen {
            Origen::Secuencial {
                siguiente,
                restantes,
                sin_borrados,
                fin,
            } => {
                if *fin || *restantes == Some(0) {
                    return None;
                }
                let cuantos = restantes.map_or(lote, |r| (r as usize).min(lote));
                let mut recorrido = self.tabla.recorrer().desde(*siguiente);
                if *sin_borrados {
                    recorrido = recorrido.sin_borrados();
                }
                let registros = match recorrido.take(cuantos).collect::<Result<Vec<_>, _>>() {
                    Ok(r) => r,
                    Err(e) => {
                        *fin = true;
                        return Some(Err(ArrowError::ExternalError(Box::new(e))));
                    }
                };
                if registros.len() < cuantos {
                    *fin = true;
                }
                if let Some(n) = restantes.as_mut() {
                    *n -= registros.len() as u64;
                }
                let ultimo = registros.last()?;
                *siguiente = ultimo.numero.saturating_add(1);
                Some(construir_lote(&self.op, &registros))
            }
            Origen::Registros {
                registros,
                posicion,
            } => {
                if *posicion >= registros.len() {
                    return None;
                }
                let fin = (*posicion + lote).min(registros.len());
                let r = construir_lote(&self.op, &registros[*posicion..fin]);
                *posicion = fin;
                Some(r)
            }
        }
    }
}

impl RecordBatchReader for Lotes {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.op.esquema)
    }
}

/// Flujo de lotes Arrow. Se consume una sola vez.
///
/// Implementa la interfaz PyCapsule de Arrow:
///
/// ```python
/// import pyarrow as pa
/// tabla = pa.table(t.arrow())                       # pyarrow >= 14
/// lector = pa.RecordBatchReader.from_stream(t.arrow())
/// import duckdb; duckdb.sql("select count(*) from lector")
/// ```
///
/// Los lotes se leen a medida que el consumidor los pide.
#[pyclass(module = "madriguera", frozen)]
pub struct LectorArrow {
    lotes: Mutex<Option<Lotes>>,
    esquema: SchemaRef,
}

impl LectorArrow {
    pub fn secuencial(
        tabla: Arc<Tabla>,
        op: OpcionesArrow,
        desde: u32,
        limite: Option<u64>,
        sin_borrados: bool,
    ) -> Self {
        let esquema = Arc::clone(&op.esquema);
        Self {
            lotes: Mutex::new(Some(Lotes {
                tabla,
                op,
                origen: Origen::Secuencial {
                    siguiente: desde,
                    restantes: limite,
                    sin_borrados,
                    fin: false,
                },
            })),
            esquema,
        }
    }

    pub fn de_registros(
        tabla: Arc<Tabla>,
        op: OpcionesArrow,
        registros: Arc<Vec<Registro>>,
    ) -> Self {
        let esquema = Arc::clone(&op.esquema);
        Self {
            lotes: Mutex::new(Some(Lotes {
                tabla,
                op,
                origen: Origen::Registros {
                    registros,
                    posicion: 0,
                },
            })),
            esquema,
        }
    }
}

fn error_arrow(e: ArrowError) -> PyErr {
    MadrigueraError::new_err(format!("error de Arrow: {e}"))
}

#[pymethods]
impl LectorArrow {
    /// Esquema en la interfaz PyCapsule (`pyarrow.schema(lector)`).
    fn __arrow_c_schema__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        let ffi = FFI_ArrowSchema::try_from(self.esquema.as_ref()).map_err(error_arrow)?;
        PyCapsule::new_with_value(py, ffi, c"arrow_schema")
    }

    /// Flujo en la interfaz PyCapsule. `requested_schema` se ignora: el
    /// esquema lo fija `Tabla.arrow` (ver `numericos` y `columnas`).
    #[pyo3(signature = (requested_schema=None))]
    fn __arrow_c_stream__<'py>(
        &self,
        py: Python<'py>,
        requested_schema: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyCapsule>> {
        let _ = requested_schema;
        let lotes = self
            .lotes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| MadrigueraError::new_err("el lector Arrow ya se consumió"))?;
        let ffi = FFI_ArrowArrayStream::new(Box::new(lotes));
        PyCapsule::new_with_value(py, ffi, c"arrow_array_stream")
    }

    /// Lee todo a un `pyarrow.Table`. Requiere pyarrow.
    fn pyarrow<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        let pa = slf.py().import("pyarrow")?;
        pa.getattr("RecordBatchReader")?
            .call_method1("from_stream", (slf,))?
            .call_method0("read_all")
    }

    /// Lee todo a un `pandas.DataFrame`. Requiere pyarrow y pandas.
    fn pandas<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        Self::pyarrow(slf)?.call_method0("to_pandas")
    }

    /// Nombres de las columnas que tendrá el flujo.
    #[getter]
    fn columnas(&self) -> Vec<String> {
        self.esquema
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .collect()
    }

    fn __repr__(&self) -> String {
        let estado = if self
            .lotes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            "pendiente"
        } else {
            "consumido"
        };
        format!(
            "<LectorArrow columnas={} {estado}>",
            self.esquema.fields().len()
        )
    }
}
