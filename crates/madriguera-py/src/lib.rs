//! Módulo de Python `madriguera._madriguera`.
//!
//! Expone tablas, búsquedas por índice, lectura en Arrow y escritura en
//! fuentes de pruebas. Las lecturas de
//! archivos se hacen sin el GIL, para que otros hilos de Python sigan
//! trabajando mientras se espera a la red.

mod arrow;
mod escritura;
mod relaciones;
mod valores;

use std::path::Path;
use std::sync::{Arc, Mutex};

use madriguera::dbf::{ConteoRegistros, Recorte, Registro};
use madriguera::expr::Tipo;
use madriguera::indice::{InformeValidacion, TagIndice};
use madriguera::{
    Codepage, Configuracion, Criterio, Error, ModoBusqueda, OpcionesApertura, Sobre, Tabla, Via,
};
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyFileNotFoundError, PyIndexError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyList, PyTuple};

use crate::arrow::LectorArrow;
use crate::valores::{registro_a_dict, valor_desde_py, Invalido};

create_exception!(
    madriguera,
    MadrigueraError,
    PyException,
    "Error base de Madriguera."
);
create_exception!(
    madriguera,
    Ocupado,
    MadrigueraError,
    "Otro proceso tiene bloqueado el rango (bloqueo SMB). Reintentar."
);
create_exception!(
    madriguera,
    ArchivoCambio,
    MadrigueraError,
    "El archivo cambió durante la operación. Reintentar."
);
create_exception!(
    madriguera,
    DatosInvalidos,
    MadrigueraError,
    "Cabecera, memo o lectura con un formato que no se puede interpretar."
);
create_exception!(
    madriguera,
    IndiceInvalido,
    MadrigueraError,
    "El CDX tiene una estructura que no se puede interpretar."
);
create_exception!(
    madriguera,
    IndiceInconsistente,
    MadrigueraError,
    "El índice no coincide con los datos de la tabla."
);
create_exception!(
    madriguera,
    ExpresionNoSoportada,
    MadrigueraError,
    "La expresión de un tag usa algo que el evaluador no conoce."
);
create_exception!(
    madriguera,
    BusquedaInvalida,
    MadrigueraError,
    "Búsqueda imposible: campo inexistente, tipo incompatible, sin índice utilizable..."
);
create_exception!(
    madriguera,
    ConfiguracionInvalida,
    MadrigueraError,
    "Archivo de configuración de fuentes con errores."
);
create_exception!(
    madriguera,
    Bloqueado,
    MadrigueraError,
    "Otro usuario (FoxPro u otro proceso) tiene bloqueado lo que hay que escribir. \
     No se escribió nada; reintentar."
);
create_exception!(
    madriguera,
    EscrituraNoPermitida,
    MadrigueraError,
    "La tabla o el campo no se puede escribir sin romper algo que el motor no mantiene. \
     No se escribió nada."
);
create_exception!(
    madriguera,
    ValorNoValido,
    MadrigueraError,
    "El valor no cabe en el campo o no corresponde a su tipo. No se escribió nada."
);
create_exception!(
    madriguera,
    RegistroCambio,
    MadrigueraError,
    "El registro no tiene los valores esperados (si_coincide): otro lo cambió. \
     No se escribió nada."
);
create_exception!(
    madriguera,
    RelacionInvalida,
    MadrigueraError,
    "La relación no existe, está mal declarada o no se puede seguir."
);

/// Convierte un error del motor en la excepción de Python que corresponde.
pub(crate) fn error_py(e: Error) -> PyErr {
    let m = e.to_string();
    match e {
        Error::Es { ref fuente, .. } if fuente.kind() == std::io::ErrorKind::NotFound => {
            PyFileNotFoundError::new_err(m)
        }
        Error::NoEncontrado { .. } => PyFileNotFoundError::new_err(m),
        Error::Ocupado { .. } => Ocupado::new_err(m),
        Error::ArchivoCambio { .. } => ArchivoCambio::new_err(m),
        Error::LecturaIncompleta { .. }
        | Error::CabeceraInvalida { .. }
        | Error::MemoInvalido { .. } => DatosInvalidos::new_err(m),
        Error::IndiceInvalido { .. } => IndiceInvalido::new_err(m),
        Error::IndiceInconsistente { .. } => IndiceInconsistente::new_err(m),
        Error::ExpresionNoSoportada { .. } => ExpresionNoSoportada::new_err(m),
        Error::BusquedaInvalida(_) => BusquedaInvalida::new_err(m),
        Error::RegistroFueraDeRango { .. } => PyIndexError::new_err(m),
        Error::CodepageNoSoportada(_) => PyValueError::new_err(m),
        Error::Configuracion(_) => ConfiguracionInvalida::new_err(m),
        Error::Bloqueado { .. } => Bloqueado::new_err(m),
        Error::EscrituraNoPermitida { .. } => EscrituraNoPermitida::new_err(m),
        Error::ValorNoValido { .. } => ValorNoValido::new_err(m),
        Error::RegistroCambio { .. } => RegistroCambio::new_err(m),
        Error::Relacion(_) => RelacionInvalida::new_err(m),
        _ => MadrigueraError::new_err(m),
    }
}

pub(crate) trait AlPy<T> {
    fn py_err(self) -> PyResult<T>;
}

impl<T> AlPy<T> for Result<T, Error> {
    fn py_err(self) -> PyResult<T> {
        self.map_err(error_py)
    }
}

// ------------------------------------------------------------- opciones

fn codepage(nombre: &str) -> PyResult<Codepage> {
    nombre.parse::<Codepage>().py_err()
}

/// Aplica las opciones de apertura recibidas de Python sobre `base`.
fn opciones(
    mut base: OpcionesApertura,
    codepage_forzada: Option<&str>,
    codepage_por_omision: Option<&str>,
    conteo: Option<&str>,
    recorte: Option<&str>,
    memo: Option<bool>,
) -> PyResult<OpcionesApertura> {
    if let Some(c) = codepage_forzada {
        base.codepage = Some(codepage(c)?);
    }
    if let Some(c) = codepage_por_omision {
        base.codepage_por_omision = codepage(c)?;
    }
    if let Some(c) = conteo {
        base.conteo = match c {
            "fisico" => ConteoRegistros::Fisico,
            "cabecera" => ConteoRegistros::Cabecera,
            otro => {
                return Err(PyValueError::new_err(format!(
                    "conteo {otro:?}: usar \"fisico\" o \"cabecera\""
                )))
            }
        };
    }
    if let Some(r) = recorte {
        base.recorte = match r {
            "ninguno" => Recorte::Ninguno,
            "derecha" => Recorte::Derecha,
            "ambos" => Recorte::Ambos,
            otro => {
                return Err(PyValueError::new_err(format!(
                    "recorte {otro:?}: usar \"ninguno\", \"derecha\" o \"ambos\""
                )))
            }
        };
    }
    if let Some(m) = memo {
        base.abrir_memo = m;
    }
    Ok(base)
}

fn parece_ruta(tabla: &str) -> bool {
    Path::new(tabla).is_file()
        || tabla.contains(['/', '\\'])
        || tabla.to_ascii_lowercase().ends_with(".dbf")
}

// ------------------------------------------------------------- módulo

/// Abre una tabla por ruta o por nombre `fuente.tabla`.
///
/// Con un nombre `fuente.tabla` se usa `config` (ruta del TOML o un objeto
/// `Configuracion`) o, si falta, la variable de entorno `MADRIGUERA_CONFIG`.
#[pyfunction]
#[pyo3(signature = (
    tabla, *, config=None, codepage=None, codepage_por_omision=None,
    conteo=None, recorte=None, memo=None
))]
#[allow(clippy::too_many_arguments)]
fn abrir(
    py: Python<'_>,
    tabla: std::path::PathBuf,
    config: Option<&Bound<'_, PyAny>>,
    codepage: Option<&str>,
    codepage_por_omision: Option<&str>,
    conteo: Option<&str>,
    recorte: Option<&str>,
    memo: Option<bool>,
) -> PyResult<PyTabla> {
    let texto = tabla.to_string_lossy().into_owned();
    if parece_ruta(&texto) {
        let op = opciones(
            OpcionesApertura::default(),
            codepage,
            codepage_por_omision,
            conteo,
            recorte,
            memo,
        )?;
        let t = py.detach(|| Tabla::abrir_con(&tabla, op)).py_err()?;
        return Ok(PyTabla::nueva(t));
    }
    let cfg = configuracion(py, config, &texto)?;
    abrir_en(
        py,
        &cfg,
        &texto,
        codepage,
        codepage_por_omision,
        conteo,
        recorte,
        memo,
    )
}

/// La configuración de `config` (ruta u objeto `Configuracion`) o, si no se
/// da, la de `MADRIGUERA_CONFIG`.
pub(crate) fn configuracion(
    py: Python<'_>,
    config: Option<&Bound<'_, PyAny>>,
    tabla: &str,
) -> PyResult<Arc<Configuracion>> {
    Ok(match config {
        Some(c) => {
            if let Ok(c) = c.cast::<PyConfiguracion>() {
                Arc::clone(&c.get().cfg)
            } else {
                let ruta: std::path::PathBuf = c.extract()?;
                Arc::new(py.detach(|| Configuracion::cargar(&ruta)).py_err()?)
            }
        }
        None => match std::env::var_os("MADRIGUERA_CONFIG") {
            Some(ruta) => Arc::new(py.detach(|| Configuracion::cargar(&ruta)).py_err()?),
            None => {
                return Err(PyFileNotFoundError::new_err(format!(
                    "{tabla:?} no es un archivo y no hay configuración de fuentes \
                     (parámetro config o variable MADRIGUERA_CONFIG)"
                )))
            }
        },
    })
}

#[allow(clippy::too_many_arguments)]
fn abrir_en(
    py: Python<'_>,
    cfg: &Configuracion,
    calificado: &str,
    codepage: Option<&str>,
    codepage_por_omision: Option<&str>,
    conteo: Option<&str>,
    recorte: Option<&str>,
    memo: Option<bool>,
) -> PyResult<PyTabla> {
    let (fuente, nombre) = calificado.split_once('.').ok_or_else(|| {
        PyValueError::new_err(format!(
            "{calificado:?} no es una ruta ni un nombre fuente.tabla"
        ))
    })?;
    let fuente = cfg.fuente(fuente).py_err()?;
    let op = opciones(
        fuente.opciones(),
        codepage,
        codepage_por_omision,
        conteo,
        recorte,
        memo,
    )?;
    let t = py
        .detach(|| Tabla::abrir_con(fuente.ruta_tabla(nombre)?, op))
        .py_err()?;
    Ok(PyTabla::nueva(t))
}

#[pymodule]
fn _madriguera(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(abrir, m)?)?;
    m.add_function(wrap_pyfunction!(escritura::abrir_escritura, m)?)?;
    m.add_class::<escritura::PyEscritor>()?;
    m.add_class::<PyTabla>()?;
    m.add_class::<PyConfiguracion>()?;
    m.add_class::<PyBusqueda>()?;
    m.add_class::<IteradorRegistros>()?;
    m.add_class::<LectorArrow>()?;
    m.add_class::<Invalido>()?;
    m.add("MadrigueraError", py.get_type::<MadrigueraError>())?;
    m.add("Ocupado", py.get_type::<Ocupado>())?;
    m.add("ArchivoCambio", py.get_type::<ArchivoCambio>())?;
    m.add("DatosInvalidos", py.get_type::<DatosInvalidos>())?;
    m.add("IndiceInvalido", py.get_type::<IndiceInvalido>())?;
    m.add("IndiceInconsistente", py.get_type::<IndiceInconsistente>())?;
    m.add(
        "ExpresionNoSoportada",
        py.get_type::<ExpresionNoSoportada>(),
    )?;
    m.add("BusquedaInvalida", py.get_type::<BusquedaInvalida>())?;
    m.add(
        "ConfiguracionInvalida",
        py.get_type::<ConfiguracionInvalida>(),
    )?;
    m.add("Bloqueado", py.get_type::<Bloqueado>())?;
    m.add(
        "EscrituraNoPermitida",
        py.get_type::<EscrituraNoPermitida>(),
    )?;
    m.add("ValorNoValido", py.get_type::<ValorNoValido>())?;
    m.add("RegistroCambio", py.get_type::<RegistroCambio>())?;
    m.add("RelacionInvalida", py.get_type::<RelacionInvalida>())?;
    Ok(())
}

// ------------------------------------------------------------- configuración

/// Fuentes de datos definidas en un archivo TOML.
#[pyclass(name = "Configuracion", module = "madriguera", frozen)]
pub struct PyConfiguracion {
    cfg: Arc<Configuracion>,
}

#[pymethods]
impl PyConfiguracion {
    #[new]
    fn new(py: Python<'_>, ruta: std::path::PathBuf) -> PyResult<Self> {
        let cfg = py.detach(|| Configuracion::cargar(&ruta)).py_err()?;
        Ok(Self { cfg: Arc::new(cfg) })
    }

    /// Fuentes definidas: nombre, ruta, modo y de qué fuente es copia de
    /// pruebas.
    fn fuentes<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let lista = PyList::empty(py);
        for f in self.cfg.fuentes() {
            let d = PyDict::new(py);
            d.set_item("nombre", f.nombre)?;
            d.set_item("ruta", f.carpeta().display().to_string())?;
            d.set_item("modo", f.def.modo.nombre())?;
            d.set_item("prueba_de", f.def.prueba_de.as_deref())?;
            let permisos = PyDict::new(py);
            for (t, ops) in &f.def.permisos {
                permisos.set_item(t, ops.iter().map(|o| o.nombre()).collect::<Vec<_>>())?;
            }
            d.set_item("permisos", permisos)?;
            d.set_item(
                "auditoria",
                f.def.auditoria.as_ref().map(|a| a.display().to_string()),
            )?;
            lista.append(d)?;
        }
        Ok(lista)
    }

    /// Nombres de las tablas de una fuente.
    fn tablas(&self, py: Python<'_>, fuente: &str) -> PyResult<Vec<String>> {
        let cfg = Arc::clone(&self.cfg);
        let fuente = fuente.to_string();
        py.detach(move || cfg.fuente(&fuente)?.tablas()).py_err()
    }

    /// Abre `fuente.tabla` con las opciones de la fuente, que se pueden
    /// cambiar con los mismos parámetros de `madriguera.abrir`.
    #[pyo3(signature = (
        nombre, *, codepage=None, codepage_por_omision=None,
        conteo=None, recorte=None, memo=None
    ))]
    #[allow(clippy::too_many_arguments)]
    fn abrir(
        &self,
        py: Python<'_>,
        nombre: &str,
        codepage: Option<&str>,
        codepage_por_omision: Option<&str>,
        conteo: Option<&str>,
        recorte: Option<&str>,
        memo: Option<bool>,
    ) -> PyResult<PyTabla> {
        abrir_en(
            py,
            &self.cfg,
            nombre,
            codepage,
            codepage_por_omision,
            conteo,
            recorte,
            memo,
        )
    }

    /// Abre `fuente.tabla` para escribir. Ver `madriguera.abrir_escritura`.
    #[pyo3(signature = (nombre, *, espera_bloqueo=3.0, auditoria=None))]
    fn abrir_escritura(
        &self,
        py: Python<'_>,
        nombre: &str,
        espera_bloqueo: f64,
        auditoria: Option<std::path::PathBuf>,
    ) -> PyResult<escritura::PyEscritor> {
        escritura::abrir_en(py, &self.cfg, nombre, espera_bloqueo, auditoria)
    }

    /// Relaciones de `fuente` o de `fuente.tabla`: las del DBC, las del
    /// código de integridad referencial y las declaradas con `[[relacion]]`.
    /// Cada una: `nombre`, `padre` y `hija` (`fuente`, `tabla`, `clave`,
    /// `tag`), `origen` (`"dbc"`, `"ri"` o `"declarada"`).
    fn relaciones<'py>(&self, py: Python<'py>, objetivo: &str) -> PyResult<Bound<'py, PyList>> {
        relaciones::relaciones(py, &self.cfg, objetivo)
    }

    /// Hijos vivos del registro `recno` de `tabla` (`fuente.tabla`), por la
    /// relación `relacion` o por todas en las que es padre. Una entrada por
    /// relación: `relacion`, `tabla`, `clave` y `busqueda` (`Busqueda`).
    #[pyo3(signature = (tabla, recno, relacion=None))]
    fn hijos<'py>(
        &self,
        py: Python<'py>,
        tabla: &str,
        recno: u32,
        relacion: Option<&str>,
    ) -> PyResult<Bound<'py, PyList>> {
        relaciones::relacionados(
            py,
            &self.cfg,
            tabla,
            recno,
            madriguera::Direccion::Hijos,
            relacion,
        )
    }

    /// Padre vivo del registro `recno` de `tabla`; como `hijos`.
    #[pyo3(signature = (tabla, recno, relacion=None))]
    fn padre<'py>(
        &self,
        py: Python<'py>,
        tabla: &str,
        recno: u32,
        relacion: Option<&str>,
    ) -> PyResult<Bound<'py, PyList>> {
        relaciones::relacionados(
            py,
            &self.cfg,
            tabla,
            recno,
            madriguera::Direccion::Padre,
            relacion,
        )
    }

    /// Comprueba las relaciones de `fuente` contra los datos: por cada una,
    /// `correcta`, `hijos`, `sin_padre`, `sin_clave` y `ejemplos` de
    /// huérfanos (`(recno, clave)`).
    #[pyo3(signature = (fuente, relacion=None))]
    fn validar_relaciones<'py>(
        &self,
        py: Python<'py>,
        fuente: &str,
        relacion: Option<&str>,
    ) -> PyResult<Bound<'py, PyList>> {
        relaciones::validar(py, &self.cfg, fuente, relacion)
    }

    fn __repr__(&self) -> String {
        let nombres: Vec<&str> = self.cfg.fuentes().map(|f| f.nombre).collect();
        format!("<Configuracion fuentes={nombres:?}>")
    }
}

// ------------------------------------------------------------- tabla

/// Tabla DBF abierta en solo lectura.
///
/// Mantiene abiertos los archivos (DBF, memo, CDX) hasta `cerrar()` o el fin
/// de un bloque `with`. Un proceso de larga duración debe cerrar las tablas
/// que no use: en Windows, un archivo abierto impide a Visual FoxPro abrirlo
/// en modo exclusivo (PACK, REINDEX).
#[pyclass(name = "Tabla", module = "madriguera", frozen)]
pub struct PyTabla {
    tabla: Mutex<Option<Arc<Tabla>>>,
}

impl PyTabla {
    fn nueva(t: Tabla) -> Self {
        Self {
            tabla: Mutex::new(Some(Arc::new(t))),
        }
    }

    fn t(&self) -> PyResult<Arc<Tabla>> {
        self.tabla
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| MadrigueraError::new_err("la tabla está cerrada"))
    }
}

fn modo_busqueda(modo: &str) -> PyResult<ModoBusqueda> {
    Ok(match modo {
        "auto" => ModoBusqueda::Auto,
        "indice" => ModoBusqueda::Indice,
        "verificar" => ModoBusqueda::Verificar,
        "recorrido" => ModoBusqueda::Recorrido,
        otro => {
            return Err(PyValueError::new_err(format!(
                "modo {otro:?}: usar \"auto\", \"indice\", \"verificar\" o \"recorrido\""
            )))
        }
    })
}

fn letra_tipo(tipo: Tipo) -> &'static str {
    match tipo {
        Tipo::Caracter => "C",
        Tipo::Numerico => "N",
        Tipo::Fecha => "D",
        Tipo::FechaHora => "T",
        Tipo::Logico => "L",
    }
}

#[pymethods]
impl PyTabla {
    #[getter]
    fn ruta(&self) -> PyResult<String> {
        Ok(self.t()?.ruta().display().to_string())
    }

    /// Codepage con que se decodifican los textos.
    #[getter]
    fn codepage(&self) -> PyResult<String> {
        Ok(self.t()?.codepage().to_string())
    }

    /// Campos visibles: nombre, tipo (letra de VFP), longitud, decimales...
    #[getter]
    fn campos<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let t = self.t()?;
        let lista = PyList::empty(py);
        for c in t.esquema().campos() {
            let d = PyDict::new(py);
            d.set_item("nombre", &c.nombre)?;
            d.set_item("tipo", c.tipo.letra().to_string())?;
            d.set_item("longitud", c.longitud)?;
            d.set_item("decimales", c.decimales)?;
            d.set_item("admite_nulo", c.admite_nulo())?;
            d.set_item("binario", c.es_binario())?;
            d.set_item("autoincremental", c.es_autoinc())?;
            lista.append(d)?;
        }
        Ok(lista)
    }

    /// Estado físico del archivo: conteos, final, archivos asociados y
    /// anomalías detectadas al abrir.
    fn diagnostico<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let t = self.t()?;
        let dg = t.diagnostico();
        let d = PyDict::new(py);
        d.set_item("registros_fisicos", dg.registros_fisicos)?;
        d.set_item("registros_cabecera", dg.registros_cabecera)?;
        d.set_item("consistente", dg.consistente())?;
        d.set_item("bytes_sobrantes", dg.bytes_sobrantes)?;
        d.set_item("termina_con_eof", dg.termina_con_eof)?;
        let ruta = |r: &Option<std::path::PathBuf>| r.as_ref().map(|p| p.display().to_string());
        d.set_item("memo", ruta(&dg.ruta_memo))?;
        d.set_item("cdx", ruta(&dg.ruta_cdx))?;
        d.set_item("dbc", t.cabecera().dbc.clone())?;
        d.set_item("anomalias", dg.anomalias.clone())?;
        Ok(d)
    }

    fn __len__(&self) -> PyResult<usize> {
        Ok(self.t()?.len() as usize)
    }

    /// Un registro por número (base 1, como `RECNO()`), como diccionario con
    /// `_recno` y `_deleted`.
    fn registro<'py>(&self, py: Python<'py>, numero: u32) -> PyResult<Bound<'py, PyDict>> {
        let t = self.t()?;
        let r = py.detach(|| t.registro(numero)).py_err()?;
        registro_a_dict(py, &r)
    }

    /// Recorre todos los registros, incluidos los borrados.
    fn __iter__(&self) -> PyResult<IteradorRegistros> {
        Ok(IteradorRegistros::nuevo(self.t()?, 1, None, false))
    }

    /// Recorre registros desde `desde` (base 1), con un máximo opcional.
    #[pyo3(signature = (desde=1, limite=None, sin_borrados=false))]
    fn recorrer(
        &self,
        desde: u32,
        limite: Option<u64>,
        sin_borrados: bool,
    ) -> PyResult<IteradorRegistros> {
        Ok(IteradorRegistros::nuevo(
            self.t()?,
            desde.max(1),
            limite,
            sin_borrados,
        ))
    }

    /// Lee registros a una lista de diccionarios. Para tablas grandes es
    /// mucho más rápido `arrow()`.
    #[pyo3(signature = (desde=1, limite=None, sin_borrados=false))]
    fn leer<'py>(
        &self,
        py: Python<'py>,
        desde: u32,
        limite: Option<u64>,
        sin_borrados: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let lista = PyList::empty(py);
        let mut it = IteradorRegistros::nuevo(self.t()?, desde.max(1), limite, sin_borrados);
        while let Some(d) = it.siguiente(py)? {
            lista.append(d)?;
        }
        Ok(lista)
    }

    /// Lee la tabla como flujo Arrow (interfaz PyCapsule): se puede pasar a
    /// `pyarrow.table()`, `pyarrow.RecordBatchReader.from_stream()`,
    /// DuckDB o Polars sin copiar datos. Ver `LectorArrow`.
    ///
    /// - `columnas`: nombres de campos a incluir (por omisión, todos).
    /// - `numericos`: `"decimal"` (Decimal128 exacto) o `"float"` (Float64)
    ///   para los campos N, F e Y.
    /// - `invalidos`: `"nulo"` convierte los valores que no se pueden
    ///   interpretar en nulos; `"error"` detiene la lectura.
    /// - `lote`: registros por lote de Arrow.
    #[pyo3(signature = (
        desde=1, limite=None, sin_borrados=false, columnas=None,
        numericos="decimal", invalidos="nulo", lote=65536
    ))]
    #[allow(clippy::too_many_arguments)]
    fn arrow(
        &self,
        desde: u32,
        limite: Option<u64>,
        sin_borrados: bool,
        columnas: Option<Vec<String>>,
        numericos: &str,
        invalidos: &str,
        lote: usize,
    ) -> PyResult<LectorArrow> {
        let t = self.t()?;
        let op = arrow::opciones(&t, columnas, numericos, invalidos, lote)?;
        Ok(LectorArrow::secuencial(
            t,
            op,
            desde.max(1),
            limite,
            sin_borrados,
        ))
    }

    /// Busca registros por un campo o por la expresión de un tag.
    ///
    /// - `buscar("NUM_DOC", "0000012345")`: igualdad.
    /// - `buscar("FECHA", desde=date(2026,1,1), hasta=date(2026,1,31))`:
    ///   rango, extremos incluidos; uno puede faltar.
    /// - `buscar("NOMBRE", "GARC", tag=True, prefijo=True)`: prefijo sobre la
    ///   expresión del tag NOMBRE (por ejemplo `UPPER(NOMBRE)`).
    /// - `buscar("NUM_DOC", valores=["0000012345", "0000012346"])`: cualquiera
    ///   de los valores. Con índice consulta cada clave; sin índice recorre la
    ///   tabla una sola vez para todas.
    ///
    /// Los textos se comparan como en el índice: distinguen mayúsculas y se
    /// rellenan con espacios. Cada registro encontrado por índice se
    /// comprueba contra los datos. `modo`: `"auto"` (índice si se puede; si
    /// no, recorrido completo), `"indice"`, `"verificar"` o `"recorrido"`.
    #[pyo3(signature = (
        campo, valor=None, *, valores=None, desde=None, hasta=None, prefijo=false, tag=false,
        modo="auto"
    ))]
    #[allow(clippy::too_many_arguments)]
    fn buscar(
        &self,
        py: Python<'_>,
        campo: String,
        valor: Option<&Bound<'_, PyAny>>,
        valores: Option<&Bound<'_, PyAny>>,
        desde: Option<&Bound<'_, PyAny>>,
        hasta: Option<&Bound<'_, PyAny>>,
        prefijo: bool,
        tag: bool,
        modo: &str,
    ) -> PyResult<PyBusqueda> {
        let t = self.t()?;
        let modo = modo_busqueda(modo)?;
        let rango = desde.is_some() || hasta.is_some();
        let criterio = if let Some(lista) = valores {
            if valor.is_some() || rango || prefijo {
                return Err(PyValueError::new_err(
                    "valores no se combina con valor, desde/hasta ni prefijo",
                ));
            }
            if lista.is_instance_of::<pyo3::types::PyString>() {
                return Err(PyTypeError::new_err(
                    "valores debe ser una lista o un conjunto, no un texto",
                ));
            }
            let mut v = Vec::new();
            for o in lista.try_iter()? {
                v.push(valor_desde_py(&o?)?);
            }
            Criterio::EnLista(v)
        } else {
            match (valor, rango, prefijo) {
                (Some(v), false, true) => {
                    Criterio::Prefijo(v.extract::<String>().map_err(|_| {
                        PyValueError::new_err("con prefijo=True el valor debe ser un texto")
                    })?)
                }
                (None, _, true) => {
                    return Err(PyValueError::new_err(
                        "con prefijo=True hay que indicar el valor",
                    ))
                }
                (Some(v), false, false) => Criterio::Igual(valor_desde_py(v)?),
                (None, true, false) => Criterio::Rango {
                    desde: desde.map(valor_desde_py).transpose()?,
                    hasta: hasta.map(valor_desde_py).transpose()?,
                },
                (Some(_), true, _) => {
                    return Err(PyValueError::new_err(
                        "indicar un valor o un rango (desde/hasta), no ambos",
                    ))
                }
                (None, false, false) => {
                    return Err(PyValueError::new_err(
                        "falta el valor buscado, la lista de valores o el rango (desde/hasta)",
                    ))
                }
            }
        };
        let busqueda = {
            let t = Arc::clone(&t);
            py.detach(move || {
                let sobre = if tag {
                    Sobre::Tag(&campo)
                } else {
                    Sobre::Campo(&campo)
                };
                t.buscar(sobre, &criterio, modo)
            })
            .py_err()?
        };
        Ok(PyBusqueda {
            tabla: t,
            registros: Arc::new(busqueda.registros),
            via: busqueda.via,
        })
    }

    /// Tags del índice estructural: expresión, filtro, tipo y si se pueden
    /// usar para buscar. Lista vacía si la tabla no tiene CDX.
    fn indices<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let t = self.t()?;
        let indice = py.detach(|| t.indice()).py_err()?;
        let lista = PyList::empty(py);
        let Some(indice) = indice else {
            return Ok(lista);
        };
        for tag in indice.tags() {
            lista.append(tag_a_dict(py, tag)?)?;
        }
        Ok(lista)
    }

    /// Compara cada entrada de los tags (o solo de `tag`) con la clave
    /// calculada de los datos. Lee el índice y la tabla completos.
    #[pyo3(signature = (tag=None, detalle=10))]
    fn validar_indice<'py>(
        &self,
        py: Python<'py>,
        tag: Option<String>,
        detalle: usize,
    ) -> PyResult<Bound<'py, PyList>> {
        let t = self.t()?;
        let informes = py
            .detach(|| -> Result<Vec<(String, InformeValidacion)>, Error> {
                let indice = t.indice()?.ok_or_else(|| {
                    Error::BusquedaInvalida(format!(
                        "{} no tiene índice CDX estructural",
                        t.ruta().display()
                    ))
                })?;
                let tags: Vec<&TagIndice> = match &tag {
                    Some(n) => vec![indice
                        .tag(n)
                        .ok_or_else(|| Error::BusquedaInvalida(format!("no existe el tag {n}")))?],
                    None => indice.tags().iter().collect(),
                };
                tags.into_iter()
                    .map(|tg| Ok((tg.tag.expresion.clone(), indice.validar(&t, tg, detalle)?)))
                    .collect()
            })
            .py_err()?;
        let lista = PyList::empty(py);
        for (expresion, i) in informes {
            lista.append(informe_a_dict(py, &expresion, &i)?)?;
        }
        Ok(lista)
    }

    /// Indica si el archivo cambió desde que se abrió o refrescó.
    fn cambio(&self, py: Python<'_>) -> PyResult<bool> {
        let t = self.t()?;
        py.detach(|| t.cambio()).py_err()
    }

    /// Si el archivo cambió, vuelve a abrirlo (registros nuevos y estructura
    /// actual). Devuelve si cambió. Los recorridos ya empezados siguen con
    /// la versión anterior.
    fn refrescar(&self, py: Python<'_>) -> PyResult<bool> {
        let t = self.t()?;
        let nueva = py
            .detach(|| -> Result<Option<Tabla>, Error> {
                if !t.cambio()? {
                    return Ok(None);
                }
                Tabla::abrir_con(t.ruta(), t.opciones().clone()).map(Some)
            })
            .py_err()?;
        let Some(nueva) = nueva else {
            return Ok(false);
        };
        let mut guarda = self.tabla.lock().unwrap_or_else(|e| e.into_inner());
        if guarda.is_some() {
            *guarda = Some(Arc::new(nueva));
        }
        Ok(true)
    }

    /// Libera los archivos. Los recorridos y lectores ya creados los
    /// mantienen abiertos hasta terminar.
    fn cerrar(&self) {
        self.tabla.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    #[getter]
    fn cerrada(&self) -> bool {
        self.tabla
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
        match self.t() {
            Ok(t) => format!(
                "<Tabla {} registros={} codepage={}>",
                t.ruta().display(),
                t.len(),
                t.codepage()
            ),
            Err(_) => "<Tabla cerrada>".to_string(),
        }
    }
}

fn tag_a_dict<'py>(py: Python<'py>, tag: &TagIndice) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("nombre", tag.nombre())?;
    d.set_item("expresion", &tag.tag.expresion)?;
    d.set_item("filtro", tag.tag.filtro.as_deref())?;
    d.set_item("longitud_clave", tag.tag.longitud_clave)?;
    d.set_item(
        "tipo",
        tag.expresion.as_ref().ok().map(|e| letra_tipo(e.tipo())),
    )?;
    d.set_item("unico", tag.tag.es_unico())?;
    d.set_item("descendente", tag.tag.descendente)?;
    d.set_item("utilizable", tag.uso_automatico().is_ok())?;
    d.set_item("motivo", tag.uso_automatico().err())?;
    Ok(d)
}

fn informe_a_dict<'py>(
    py: Python<'py>,
    expresion: &str,
    i: &InformeValidacion,
) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("tag", &i.tag)?;
    d.set_item("expresion", expresion)?;
    d.set_item("correcto", i.correcto())?;
    d.set_item("no_validable", i.no_validable.as_deref())?;
    d.set_item("entradas", i.entradas)?;
    d.set_item("correctas", i.correctas)?;
    d.set_item("discrepancias", i.discrepancias)?;
    d.set_item("fuera_de_orden", i.fuera_de_orden)?;
    d.set_item("fuera_de_tabla", i.fuera_de_tabla)?;
    d.set_item("registros_repetidos", i.registros_repetidos)?;
    d.set_item("claves_repetidas", i.claves_repetidas)?;
    d.set_item("registros_ausentes", i.registros_ausentes)?;
    d.set_item("ejemplos_ausentes", i.ejemplos_ausentes.clone())?;
    d.set_item(
        "ausentes_no_comprobados",
        i.ausentes_no_comprobados.as_deref(),
    )?;
    let detalle = PyList::empty(py);
    for x in &i.detalle {
        let e = PyDict::new(py);
        e.set_item("registro", x.registro)?;
        e.set_item("clave_indice", PyBytes::new(py, &x.clave_indice))?;
        match &x.clave_calculada {
            Ok(k) => {
                e.set_item("clave_calculada", PyBytes::new(py, k))?;
                e.set_item("error", py.None())?;
            }
            Err(m) => {
                e.set_item("clave_calculada", py.None())?;
                e.set_item("error", m)?;
            }
        }
        detalle.append(e)?;
    }
    d.set_item("detalle", detalle)?;
    Ok(d)
}

// ------------------------------------------------------------- recorrido

/// Iterador de registros como diccionarios. Lee por lotes sin el GIL.
#[pyclass(module = "madriguera")]
pub struct IteradorRegistros {
    tabla: Arc<Tabla>,
    siguiente: u32,
    restantes: Option<u64>,
    sin_borrados: bool,
    pendientes: std::collections::VecDeque<Registro>,
    fin: bool,
}

const LOTE_DICT: usize = 2048;

impl IteradorRegistros {
    fn nuevo(tabla: Arc<Tabla>, desde: u32, limite: Option<u64>, sin_borrados: bool) -> Self {
        Self {
            tabla,
            siguiente: desde,
            restantes: limite,
            sin_borrados,
            pendientes: Default::default(),
            fin: false,
        }
    }

    fn siguiente<'py>(&mut self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
        if self.restantes == Some(0) {
            return Ok(None);
        }
        if self.pendientes.is_empty() && !self.fin {
            let cuantos = self
                .restantes
                .map_or(LOTE_DICT, |r| (r as usize).min(LOTE_DICT));
            let (t, desde, sb) = (Arc::clone(&self.tabla), self.siguiente, self.sin_borrados);
            let lote = py
                .detach(move || {
                    let mut r = t.recorrer().desde(desde);
                    if sb {
                        r = r.sin_borrados();
                    }
                    r.take(cuantos).collect::<Result<Vec<_>, _>>()
                })
                .py_err()?;
            if lote.len() < cuantos {
                self.fin = true;
            }
            if let Some(ultimo) = lote.last() {
                self.siguiente = ultimo.numero.saturating_add(1);
            }
            self.pendientes.extend(lote);
        }
        let Some(r) = self.pendientes.pop_front() else {
            return Ok(None);
        };
        if let Some(n) = self.restantes.as_mut() {
            *n -= 1;
        }
        registro_a_dict(py, &r).map(Some)
    }
}

#[pymethods]
impl IteradorRegistros {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__<'py>(&mut self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyDict>>> {
        self.siguiente(py)
    }
}

// ------------------------------------------------------------- búsqueda

/// Resultado de `Tabla.buscar`.
#[pyclass(name = "Busqueda", module = "madriguera", frozen)]
pub struct PyBusqueda {
    tabla: Arc<Tabla>,
    registros: Arc<Vec<Registro>>,
    via: Via,
}

#[pymethods]
impl PyBusqueda {
    /// Registros encontrados como diccionarios, incluidos los borrados
    /// (`_deleted`), en orden del índice o físico si se recorrió la tabla.
    #[getter]
    fn registros<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let lista = PyList::empty(py);
        for r in self.registros.iter() {
            lista.append(registro_a_dict(py, r)?)?;
        }
        Ok(lista)
    }

    /// Números de registro (`RECNO()`) encontrados.
    #[getter]
    fn numeros(&self) -> Vec<u32> {
        self.registros.iter().map(|r| r.numero).collect()
    }

    /// `"indice"`, `"verificada"` (índice comprobado con recorrido) o
    /// `"recorrido"`.
    #[getter]
    fn via(&self) -> &'static str {
        match self.via {
            Via::Indice { .. } => "indice",
            Via::Verificada { .. } => "verificada",
            Via::Recorrido { .. } => "recorrido",
        }
    }

    /// Tag usado, si se usó el índice.
    #[getter]
    fn tag(&self) -> Option<&str> {
        match &self.via {
            Via::Indice { tag } | Via::Verificada { tag } => Some(tag),
            Via::Recorrido { .. } => None,
        }
    }

    /// Por qué se recorrió la tabla en lugar de usar el índice.
    #[getter]
    fn motivo(&self) -> Option<&str> {
        match &self.via {
            Via::Recorrido { motivo } => Some(motivo),
            _ => None,
        }
    }

    /// Los registros encontrados como flujo Arrow; mismos parámetros que
    /// `Tabla.arrow`.
    #[pyo3(signature = (columnas=None, numericos="decimal", invalidos="nulo", lote=65536))]
    fn arrow(
        &self,
        columnas: Option<Vec<String>>,
        numericos: &str,
        invalidos: &str,
        lote: usize,
    ) -> PyResult<LectorArrow> {
        let op = arrow::opciones(&self.tabla, columnas, numericos, invalidos, lote)?;
        Ok(LectorArrow::de_registros(
            Arc::clone(&self.tabla),
            op,
            Arc::clone(&self.registros),
        ))
    }

    fn __len__(&self) -> usize {
        self.registros.len()
    }

    fn __repr__(&self) -> String {
        let detalle = match &self.via {
            Via::Indice { tag } | Via::Verificada { tag } => format!("tag={tag}"),
            Via::Recorrido { motivo } => format!("motivo={motivo:?}"),
        };
        format!(
            "<Busqueda registros={} via={} {detalle}>",
            self.registros.len(),
            self.via()
        )
    }
}
