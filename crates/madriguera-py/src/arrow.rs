//! Lectura en Arrow, entregada a Python por la interfaz PyCapsule
//! (`__arrow_c_stream__`), que aceptan pyarrow, Polars y DuckDB. La
//! conversión está en `madriguera::arrow`.

use std::sync::{Arc, Mutex};

use arrow_array::ffi_stream::FFI_ArrowArrayStream;
use arrow_array::RecordBatchReader;
use arrow_schema::ffi::FFI_ArrowSchema;
use arrow_schema::{ArrowError, SchemaRef};
use madriguera::arrow::{Invalidos, Lotes, Numericos, OpcionesArrow};
use madriguera::dbf::Registro;
use madriguera::Tabla;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyCapsule;

use crate::MadrigueraError;

/// Opciones de `Tabla.arrow` y `Busqueda.arrow`.
pub fn opciones(
    t: &Tabla,
    columnas: Option<Vec<String>>,
    numericos: &str,
    invalidos: &str,
    lote: usize,
) -> PyResult<OpcionesArrow> {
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
    let indices = columnas
        .map(|nombres| {
            nombres
                .iter()
                .map(|n| {
                    todos
                        .iter()
                        .position(|c| c.nombre.eq_ignore_ascii_case(n))
                        .ok_or_else(|| PyValueError::new_err(format!("no existe el campo {n}")))
                })
                .collect::<PyResult<Vec<_>>>()
        })
        .transpose()?;
    Ok(OpcionesArrow::nuevas(
        t,
        indices.as_deref(),
        numericos,
        invalidos,
        lote,
    ))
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
        Self::nuevo(Lotes::secuencial(tabla, op, desde, limite, sin_borrados))
    }

    pub fn de_registros(
        tabla: Arc<Tabla>,
        op: OpcionesArrow,
        registros: Arc<Vec<Registro>>,
    ) -> Self {
        Self::nuevo(Lotes::de_registros(tabla, op, registros))
    }

    fn nuevo(lotes: Lotes) -> Self {
        Self {
            esquema: lotes.schema(),
            lotes: Mutex::new(Some(lotes)),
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
