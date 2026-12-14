//! Escritura en fuentes de pruebas desde Python: `madriguera.abrir_escritura`
//! y la clase `Escritor`.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use madriguera::{Auditoria, Cambio, Configuracion, Ejecucion, Error, Escritor, TratoNulo, Valor};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};

use crate::valores::{json_a_py, valor_a_py, valor_para_escribir};
use crate::{configuracion, error_py, AlPy, MadrigueraError};

/// Abre `fuente.tabla` para escribir. La fuente tiene que ser una copia de
/// pruebas (`modo = "escritura"` y `prueba_de`) o de producción
/// (`modo = "produccion"`), y en ese caso solo se permite lo que diga
/// `permisos`. Nunca se abre una ruta suelta.
///
/// - `espera_bloqueo`: segundos que se espera a que otro usuario suelte un
///   bloqueo antes de lanzar `Bloqueado`.
/// - `auditoria`: archivo JSONL donde se anota cada escritura hecha. Si la
///   fuente declara su propia `auditoria`, se usa esa y este se ignora.
#[pyfunction]
#[pyo3(signature = (tabla, *, config=None, espera_bloqueo=3.0, auditoria=None))]
pub fn abrir_escritura(
    py: Python<'_>,
    tabla: &str,
    config: Option<&Bound<'_, PyAny>>,
    espera_bloqueo: f64,
    auditoria: Option<PathBuf>,
) -> PyResult<PyEscritor> {
    let cfg = configuracion(py, config, tabla)?;
    abrir_en(py, &cfg, tabla, espera_bloqueo, auditoria)
}

pub(crate) fn abrir_en(
    py: Python<'_>,
    cfg: &Configuracion,
    tabla: &str,
    espera_bloqueo: f64,
    auditoria: Option<PathBuf>,
) -> PyResult<PyEscritor> {
    if !tabla.contains('.') || tabla.contains(['/', '\\']) {
        return Err(PyValueError::new_err(format!(
            "{tabla:?}: para escribir se indica la tabla como fuente.tabla, no como ruta"
        )));
    }
    let espera = Duration::try_from_secs_f64(espera_bloqueo)
        .map_err(|_| PyValueError::new_err("espera_bloqueo debe ser un número de segundos >= 0"))?;
    let mut e = py.detach(|| cfg.abrir_escritura(tabla)).py_err()?;
    e.esperar_bloqueos(espera);
    // Si la fuente declara auditoría, el escritor ya anota cada escritura.
    let auditoria = if e.audita().is_some() {
        None
    } else {
        auditoria.map(Auditoria::nueva)
    };
    Ok(PyEscritor {
        nombre: tabla.to_string(),
        escritor: Mutex::new(Some(e)),
        auditoria,
    })
}

/// Tabla de una fuente de pruebas abierta para escribir.
///
/// Cada operación toma los mismos bloqueos que Visual FoxPro 9, escribe y
/// los suelta: se puede usar con FoxPro trabajando sobre la misma tabla. Lo
/// que el motor no sabe mantener (tags FOR o UNIQUE, triggers del DBC...)
/// se rechaza con `EscrituraNoPermitida` antes de escribir nada.
///
/// Las escrituras se aplican; con `simular=True` solo se calcula el
/// resultado. Los valores pueden ser str, int, float, Decimal, bool, date,
/// datetime, bytes o None (NULL si el campo lo admite; si no, en blanco).
/// Un texto en un campo numérico, fecha o lógico se interpreta
/// (`"12.50"`, `"2026-03-04"`, `"T"`).
#[pyclass(name = "Escritor", module = "madriguera", frozen)]
pub struct PyEscritor {
    nombre: String,
    escritor: Mutex<Option<Escritor>>,
    auditoria: Option<Auditoria>,
}

/// Valores ya convertidos desde Python, a falta de adaptarlos al campo.
type Pares = Vec<(String, Valor)>;

fn pares(d: Option<&Bound<'_, PyDict>>) -> PyResult<Pares> {
    let Some(d) = d else {
        return Ok(Vec::new());
    };
    d.iter()
        .map(|(k, v)| Ok((k.extract::<String>()?, valor_para_escribir(&v)?)))
        .collect()
}

fn adaptados(e: &Escritor, p: Pares) -> Result<Pares, Error> {
    p.into_iter()
        .map(|(c, v)| {
            let v = e.adaptar(&c, v, TratoNulo::OBlanco)?;
            Ok((c, v))
        })
        .collect()
}

fn como_ref(p: &Pares) -> Vec<(&str, Valor)> {
    p.iter().map(|(c, v)| (c.as_str(), v.clone())).collect()
}

fn ejecucion(simular: bool) -> Ejecucion {
    if simular {
        Ejecucion::Simular
    } else {
        Ejecucion::Aplicar
    }
}

#[derive(Clone, Copy)]
enum Operacion {
    Cambiar,
    Borrar,
    Recuperar,
}

impl Operacion {
    fn nombre(self) -> &'static str {
        match self {
            Operacion::Cambiar => "cambiar",
            Operacion::Borrar => "borrar",
            Operacion::Recuperar => "recuperar",
        }
    }
}

impl PyEscritor {
    /// Ejecuta `f` con el escritor, sin el GIL.
    fn con<R: Send>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut Escritor) -> Result<R, Error> + Send,
    ) -> PyResult<R> {
        py.detach(|| {
            let mut g = self.escritor.lock().unwrap_or_else(|e| e.into_inner());
            match g.as_mut() {
                Some(e) => f(e).map_err(Some),
                None => Err(None),
            }
        })
        .map_err(|e| match e {
            Some(e) => error_py(e),
            None => MadrigueraError::new_err("el escritor está cerrado"),
        })
    }

    /// Anota la escritura en la auditoría, si se hizo y hay auditoría.
    fn anotar(&self, py: Python<'_>, informe: &serde_json::Value, escrito: bool) -> PyResult<()> {
        if let (true, Some(a)) = (escrito, &self.auditoria) {
            py.detach(|| a.anotar(informe, None)).py_err()?;
        }
        Ok(())
    }

    fn modificar(
        &self,
        py: Python<'_>,
        op: Operacion,
        recno: u32,
        valores: Pares,
        si_coincide: Pares,
        simular: bool,
    ) -> PyResult<Py<PyDict>> {
        let cambio = self.con(py, |e| {
            let valores = adaptados(e, valores)?;
            let esperado = if si_coincide.is_empty() {
                None
            } else {
                let c = adaptados(e, si_coincide)?;
                Some(e.coincide(recno, &como_ref(&c))?)
            };
            let ej = ejecucion(simular);
            match op {
                Operacion::Cambiar => e.cambiar(recno, &como_ref(&valores), esperado.as_ref(), ej),
                Operacion::Borrar => e.borrar(recno, esperado.as_ref(), ej),
                Operacion::Recuperar => e.recuperar(recno, esperado.as_ref(), ej),
            }
        })?;
        let informe = cambio.informe(&self.nombre, op.nombre(), !simular);
        self.anotar(py, &informe, cambio.escrito)?;
        informe_cambio(py, &self.nombre, op, &cambio, !simular)
    }
}

/// El informe del núcleo, con valores de Python en lugar de JSON.
fn informe_cambio(
    py: Python<'_>,
    tabla: &str,
    op: Operacion,
    c: &Cambio,
    aplicar: bool,
) -> PyResult<Py<PyDict>> {
    let d = PyDict::new(py);
    d.set_item("tabla", tabla)?;
    d.set_item("operacion", op.nombre())?;
    d.set_item("recno", c.numero)?;
    d.set_item("aplicar", aplicar)?;
    d.set_item("escrito", c.escrito)?;
    let borrado = PyDict::new(py);
    borrado.set_item("antes", c.antes.borrado)?;
    borrado.set_item("despues", c.despues.borrado)?;
    d.set_item("borrado", borrado)?;
    let cambios = PyDict::new(py);
    for (campo, antes, despues) in c.diferencias() {
        let x = PyDict::new(py);
        x.set_item("antes", valor_a_py(py, antes)?)?;
        x.set_item("despues", valor_a_py(py, despues)?)?;
        cambios.set_item(campo, x)?;
    }
    d.set_item("cambios", cambios)?;
    let cascada = PyList::empty(py);
    for b in &c.cascada {
        let x = PyDict::new(py);
        x.set_item("tabla", &b.tabla)?;
        x.set_item("recno", b.numero)?;
        cascada.append(x)?;
    }
    d.set_item("cascada", cascada)?;
    Ok(d.unbind())
}

#[pymethods]
impl PyEscritor {
    /// Nombre `fuente.tabla`.
    #[getter]
    fn nombre(&self) -> &str {
        &self.nombre
    }

    /// Qué se puede escribir: `cambios`, `bajas`, `recuperar` y `altas`
    /// (`True` o `{"no": motivo}`), `cascada_bajas`, `cascada_cambios`,
    /// `obligatorios_alta`,
    /// `campos_libres` y
    /// `campos_bloqueados` (campo → motivo).
    fn escribible(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let v = self.con(py, |e| Ok(e.escribible()))?;
        Ok(json_a_py(py, &v)?.unbind())
    }

    /// Cambia campos del registro `recno`. Con `si_coincide`, solo si el
    /// registro tiene esos valores (si no, `RegistroCambio`). Devuelve
    /// `{tabla, operacion, recno, aplicar, escrito, borrado, cambios,
    /// cascada}`; `cambios` tiene `{campo: {"antes", "despues"}}` de lo que
    /// cambia y `cascada`, `[{"tabla", "recno"}]` de los hijos dados de baja.
    #[pyo3(signature = (recno, valores, *, si_coincide=None, simular=false))]
    fn cambiar(
        &self,
        py: Python<'_>,
        recno: u32,
        valores: &Bound<'_, PyDict>,
        si_coincide: Option<&Bound<'_, PyDict>>,
        simular: bool,
    ) -> PyResult<Py<PyDict>> {
        let v = pares(Some(valores))?;
        let c = pares(si_coincide)?;
        self.modificar(py, Operacion::Cambiar, recno, v, c, simular)
    }

    /// Marca el registro `recno` como borrado (`DELETE`).
    #[pyo3(signature = (recno, *, si_coincide=None, simular=false))]
    fn borrar(
        &self,
        py: Python<'_>,
        recno: u32,
        si_coincide: Option<&Bound<'_, PyDict>>,
        simular: bool,
    ) -> PyResult<Py<PyDict>> {
        let c = pares(si_coincide)?;
        self.modificar(py, Operacion::Borrar, recno, Vec::new(), c, simular)
    }

    /// Quita la marca de borrado del registro `recno` (`RECALL`).
    #[pyo3(signature = (recno, *, si_coincide=None, simular=false))]
    fn recuperar(
        &self,
        py: Python<'_>,
        recno: u32,
        si_coincide: Option<&Bound<'_, PyDict>>,
        simular: bool,
    ) -> PyResult<Py<PyDict>> {
        let c = pares(si_coincide)?;
        self.modificar(py, Operacion::Recuperar, recno, Vec::new(), c, simular)
    }

    /// Añade un registro (`INSERT`). Los campos que no se den quedan en blanco
    /// como en VFP, y los autoincrementales toman su valor. Devuelve
    /// `{tabla, operacion, recno, aplicar, escrito, valores}`.
    #[pyo3(signature = (valores=None, *, simular=false))]
    fn agregar(
        &self,
        py: Python<'_>,
        valores: Option<&Bound<'_, PyDict>>,
        simular: bool,
    ) -> PyResult<Py<PyDict>> {
        let v = pares(valores)?;
        let alta = self.con(py, |e| {
            let v = adaptados(e, v)?;
            e.agregar(&como_ref(&v), ejecucion(simular))
        })?;
        let informe = alta.informe(&self.nombre, !simular);
        self.anotar(py, &informe, alta.escrito)?;
        let d = PyDict::new(py);
        d.set_item("tabla", &self.nombre)?;
        d.set_item("operacion", "agregar")?;
        d.set_item("recno", alta.numero)?;
        d.set_item("aplicar", !simular)?;
        d.set_item("escrito", alta.escrito)?;
        let valores = PyDict::new(py);
        for (c, v) in alta.registro.pares() {
            valores.set_item(c, valor_a_py(py, v)?)?;
        }
        d.set_item("valores", valores)?;
        Ok(d.unbind())
    }

    /// Cierra los archivos. Las operaciones posteriores fallan.
    fn cerrar(&self) {
        self.escritor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    #[getter]
    fn cerrado(&self) -> bool {
        self.escritor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, _args: &Bound<'_, PyTuple>) -> bool {
        self.cerrar();
        false
    }

    fn __repr__(&self) -> String {
        format!(
            "<Escritor {}{}>",
            self.nombre,
            if self.cerrado() { " cerrado" } else { "" }
        )
    }
}
