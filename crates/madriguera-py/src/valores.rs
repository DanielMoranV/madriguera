//! Conversión de valores entre el motor y Python.

use chrono::{Datelike, NaiveDate, NaiveDateTime};
use madriguera::dbf::Registro;
use madriguera::Valor;
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyString};
use pyo3::IntoPyObjectExt;
use rust_decimal::Decimal;

/// Valor que no se pudo interpretar. Conserva los bytes originales.
#[pyclass(module = "madriguera", frozen)]
pub struct Invalido {
    bruto: Vec<u8>,
    #[pyo3(get)]
    motivo: String,
}

#[pymethods]
impl Invalido {
    /// Bytes tal como están en el archivo.
    #[getter]
    fn bruto<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.bruto)
    }

    fn __repr__(&self) -> String {
        format!(
            "<Invalido {:?} bruto={}>",
            self.motivo,
            self.bruto
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ")
        )
    }

    fn __bool__(&self) -> bool {
        false
    }
}

/// `Valor` → objeto de Python. NULL y los valores en blanco son `None`.
pub fn valor_a_py<'py>(py: Python<'py>, v: &Valor) -> PyResult<Bound<'py, PyAny>> {
    match v {
        Valor::Nulo | Valor::Vacio => Ok(py.None().into_bound(py)),
        Valor::Texto(s) => s.into_bound_py_any(py),
        Valor::Numero(d) | Valor::Moneda(d) => d.into_bound_py_any(py),
        Valor::Entero(i) => i.into_bound_py_any(py),
        Valor::Doble(f) => f.into_bound_py_any(py),
        Valor::Logico(b) => b.into_bound_py_any(py),
        // Python solo tiene los años 1 a 9999: lo demás, como inválido, para
        // que un dato así no impida leer la tabla.
        Valor::Fecha(f) if !(1..=9999).contains(&f.year()) => fuera_de_rango(py, v),
        Valor::FechaHora(f) if !(1..=9999).contains(&f.year()) => fuera_de_rango(py, v),
        Valor::Fecha(f) => f.into_bound_py_any(py),
        Valor::FechaHora(f) => f.into_bound_py_any(py),
        Valor::Binario(b) => Ok(PyBytes::new(py, b).into_any()),
        Valor::Invalido { bruto, motivo } => Invalido {
            bruto: bruto.clone(),
            motivo: motivo.clone(),
        }
        .into_bound_py_any(py),
    }
}

/// Fecha que Python no puede representar → `Invalido` con el texto de la fecha.
fn fuera_de_rango<'py>(py: Python<'py>, v: &Valor) -> PyResult<Bound<'py, PyAny>> {
    let texto = match v {
        Valor::Fecha(f) => f.to_string(),
        Valor::FechaHora(f) => f.to_string(),
        _ => String::new(),
    };
    Invalido {
        bruto: texto.clone().into_bytes(),
        motivo: format!("{texto} está fuera de los años 1 a 9999 que admite Python"),
    }
    .into_bound_py_any(py)
}

/// Registro → `dict` con `_recno`, `_deleted` y los campos.
pub fn registro_a_dict<'py>(py: Python<'py>, r: &Registro) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("_recno", r.numero)?;
    d.set_item("_deleted", r.borrado)?;
    for (nombre, valor) in r.pares() {
        d.set_item(nombre, valor_a_py(py, valor)?)?;
    }
    Ok(d)
}

/// Objeto de Python → `Valor` para buscar.
pub fn valor_desde_py(o: &Bound<'_, PyAny>) -> PyResult<Valor> {
    convertir(o, "buscar")
}

/// Objeto de Python → `Valor` para escribir: como para buscar, más `None`
/// (NULL, o en blanco si el campo no admite NULL) y `bytes` (campos y memos
/// binarios).
pub fn valor_para_escribir(o: &Bound<'_, PyAny>) -> PyResult<Valor> {
    if o.is_none() {
        return Ok(Valor::Nulo);
    }
    if let Ok(b) = o.cast::<PyBytes>() {
        return Ok(Valor::Binario(b.as_bytes().to_vec()));
    }
    convertir(o, "escribir")
}

/// `serde_json::Value` → objeto de Python (dict, list, str, int, float,
/// bool o None).
pub fn json_a_py<'py>(py: Python<'py>, v: &serde_json::Value) -> PyResult<Bound<'py, PyAny>> {
    use serde_json::Value as J;
    Ok(match v {
        J::Null => py.None().into_bound(py),
        J::Bool(b) => b.into_bound_py_any(py)?,
        J::Number(n) => match n.as_i64() {
            Some(i) => i.into_bound_py_any(py)?,
            None => n.as_f64().into_bound_py_any(py)?,
        },
        J::String(s) => s.into_bound_py_any(py)?,
        J::Array(a) => {
            let l = pyo3::types::PyList::empty(py);
            for x in a {
                l.append(json_a_py(py, x)?)?;
            }
            l.into_any()
        }
        J::Object(o) => {
            let d = PyDict::new(py);
            for (k, x) in o {
                d.set_item(k, json_a_py(py, x)?)?;
            }
            d.into_any()
        }
    })
}

fn convertir(o: &Bound<'_, PyAny>, verbo: &str) -> PyResult<Valor> {
    // bool antes que int: en Python, bool es subclase de int.
    if o.is_instance_of::<PyBool>() {
        return Ok(Valor::Logico(o.extract()?));
    }
    if o.is_instance_of::<PyInt>() {
        let n: i64 = o.extract()?;
        return Ok(match i32::try_from(n) {
            Ok(i) => Valor::Entero(i),
            Err(_) => Valor::Numero(Decimal::from(n)),
        });
    }
    if o.is_instance_of::<PyFloat>() {
        return Ok(Valor::Doble(o.extract()?));
    }
    if o.is_instance_of::<PyString>() {
        return Ok(Valor::Texto(o.extract()?));
    }
    // datetime antes que date: datetime es subclase de date.
    if let Ok(f) = o.extract::<NaiveDateTime>() {
        return Ok(Valor::FechaHora(f));
    }
    if let Ok(f) = o.extract::<NaiveDate>() {
        return Ok(Valor::Fecha(f));
    }
    if let Ok(d) = o.extract::<Decimal>() {
        return Ok(Valor::Numero(d));
    }
    Err(PyTypeError::new_err(format!(
        "no se puede {verbo} un valor de tipo {}: usar str, int, float, \
         Decimal, bool, date o datetime (sin zona horaria){}",
        o.get_type().name()?,
        if verbo == "escribir" {
            ", bytes o None"
        } else {
            ""
        }
    )))
}
