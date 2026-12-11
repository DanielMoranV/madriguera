//! Relaciones entre tablas desde Python (`Configuracion.relaciones`,
//! `hijos`, `padre`, `validar_relaciones`).

use std::sync::Arc;

use madriguera::relaciones::{Comprobacion, Direccion, Extremo, Origen, Relacion};
use madriguera::Configuracion;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use crate::valores::valor_a_py;
use crate::{AlPy, PyBusqueda};

fn extremo<'py>(py: Python<'py>, e: &Extremo) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("fuente", &e.fuente)?;
    d.set_item("tabla", &e.tabla)?;
    d.set_item("clave", &e.clave)?;
    d.set_item("tag", e.tag.as_deref())?;
    Ok(d)
}

pub(crate) fn relacion_a_dict<'py>(py: Python<'py>, r: &Relacion) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("nombre", &r.nombre)?;
    d.set_item("padre", extremo(py, &r.padre)?)?;
    d.set_item("hija", extremo(py, &r.hija)?)?;
    d.set_item("origen", r.origen.nombre())?;
    if let Origen::Dbc { riinfo } = &r.origen {
        d.set_item("riinfo", riinfo)?;
    }
    Ok(d)
}

/// Relaciones de `fuente` o de `fuente.tabla`.
pub(crate) fn relaciones<'py>(
    py: Python<'py>,
    cfg: &Arc<Configuracion>,
    objetivo: &str,
) -> PyResult<Bound<'py, PyList>> {
    let cfg = Arc::clone(cfg);
    let objetivo = objetivo.to_string();
    let rels = py
        .detach(move || {
            if objetivo.contains('.') {
                cfg.relaciones_de(&objetivo)
            } else {
                cfg.relaciones(&objetivo)
            }
        })
        .py_err()?;
    let lista = PyList::empty(py);
    for r in &rels {
        lista.append(relacion_a_dict(py, r)?)?;
    }
    Ok(lista)
}

/// Hijos o padre: una entrada por relación con `relacion`, `tabla`, `clave`
/// y `busqueda` (`Busqueda`, solo registros vivos).
pub(crate) fn relacionados<'py>(
    py: Python<'py>,
    cfg: &Arc<Configuracion>,
    tabla: &str,
    recno: u32,
    direccion: Direccion,
    relacion: Option<&str>,
) -> PyResult<Bound<'py, PyList>> {
    let cfg = Arc::clone(cfg);
    let (tabla, relacion) = (tabla.to_string(), relacion.map(str::to_string));
    let grupos = py
        .detach(move || {
            let grupos = cfg.relacionados(&tabla, recno, direccion, relacion.as_deref())?;
            grupos
                .into_iter()
                .map(|g| Ok((cfg.abrir(&g.tabla)?, g)))
                .collect::<madriguera::Resultado<Vec<_>>>()
        })
        .py_err()?;
    let lista = PyList::empty(py);
    for (t, g) in grupos {
        let d = PyDict::new(py);
        d.set_item("relacion", relacion_a_dict(py, &g.relacion)?)?;
        d.set_item("tabla", &g.tabla)?;
        d.set_item("clave", valor_a_py(py, &g.clave)?)?;
        d.set_item(
            "busqueda",
            Py::new(
                py,
                PyBusqueda {
                    tabla: Arc::new(t),
                    registros: Arc::new(g.busqueda.registros),
                    via: g.busqueda.via,
                },
            )?,
        )?;
        lista.append(d)?;
    }
    Ok(lista)
}

fn comprobacion<'py>(py: Python<'py>, c: &Comprobacion) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("relacion", relacion_a_dict(py, &c.relacion)?)?;
    d.set_item("correcta", c.correcta())?;
    d.set_item("hijos", c.hijos)?;
    d.set_item("sin_padre", c.sin_padre)?;
    d.set_item("sin_clave", c.sin_clave)?;
    d.set_item("ejemplos", c.ejemplos.clone())?;
    Ok(d)
}

pub(crate) fn validar<'py>(
    py: Python<'py>,
    cfg: &Arc<Configuracion>,
    fuente: &str,
    relacion: Option<&str>,
) -> PyResult<Bound<'py, PyList>> {
    let cfg = Arc::clone(cfg);
    let (fuente, relacion) = (fuente.to_string(), relacion.map(str::to_string));
    let r = py
        .detach(move || cfg.comprobar_relaciones(&fuente, relacion.as_deref()))
        .py_err()?;
    let lista = PyList::empty(py);
    for c in &r {
        lista.append(comprobacion(py, c)?)?;
    }
    Ok(lista)
}
