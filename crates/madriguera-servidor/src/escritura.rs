//! Rutas de escritura: altas, cambios, bajas y recuperaciones en fuentes de
//! pruebas, para clientes con la fuente en su lista `escribir`.
//!
//! Cada petición abre su `Escritor`, que toma los bloqueos de VFP 9, escribe
//! y los suelta. Toda escritura hecha se anota en la auditoría con el
//! cliente. Los campos ocultos al cliente no existen tampoco al escribir.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use madriguera::{Ejecucion, Error, Escritor, TratoNulo, Valor};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::api::{permitir, Cli, Res};
use crate::config::Cliente;
use crate::error::ErrorApi;
use crate::estado::Estado;
use crate::vista::Vista;

fn permitir_escritura(estado: &Estado, cliente: &Cliente, fuente: &str) -> Res<()> {
    permitir(estado, cliente, fuente)?;
    if !cliente.puede_escribir(fuente) {
        return Err(ErrorApi::nuevo(
            StatusCode::FORBIDDEN,
            "sin_permiso_escritura",
            format!(
                "el cliente {} no puede escribir en la fuente {fuente}",
                cliente.nombre
            ),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CuerpoAlta {
    #[serde(default)]
    valores: Map<String, Value>,
    #[serde(default)]
    simular: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CuerpoCambio {
    valores: Map<String, Value>,
    si_coincide: Option<Map<String, Value>>,
    #[serde(default)]
    simular: bool,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct CuerpoMarca {
    si_coincide: Option<Map<String, Value>>,
    #[serde(default)]
    simular: bool,
}

/// Valor JSON → `Valor` sin adaptar: `null` es NULL (o en blanco si el campo
/// no lo admite), los números se toman por su texto (sin pasar por un doble).
fn valor_json(campo: &str, v: &Value) -> Res<Valor> {
    Ok(match v {
        Value::Null => Valor::Nulo,
        Value::Bool(b) => Valor::Logico(*b),
        Value::String(s) => Valor::Texto(s.clone()),
        Value::Number(n) => match n.as_i64().map(i32::try_from) {
            Some(Ok(i)) => Valor::Entero(i),
            _ => Valor::Numero(n.to_string().parse().map_err(|_| {
                ErrorApi::from(Error::ValorNoValido {
                    campo: campo.to_ascii_uppercase(),
                    motivo: format!("{n} no cabe en un decimal"),
                })
            })?),
        },
        otro => {
            return Err(ErrorApi::from(Error::ValorNoValido {
                campo: campo.to_ascii_uppercase(),
                motivo: format!("{otro} no es un texto, número, lógico ni null"),
            }))
        }
    })
}

/// Valores de la petición, adaptados al tipo de cada campo. Un campo oculto
/// da el mismo error que uno que no existe.
fn valores(e: &Escritor, v: &Vista, m: &Map<String, Value>) -> Res<Vec<(String, Valor)>> {
    m.iter()
        .map(|(c, x)| {
            if !v.nombre_visible(e.tabla(), c) {
                return Err(Error::BusquedaInvalida(format!(
                    "no existe el campo {}",
                    c.to_ascii_uppercase()
                ))
                .into());
            }
            let x = e.adaptar(c, valor_json(c, x)?, TratoNulo::OBlanco)?;
            Ok((c.clone(), x))
        })
        .collect()
}

fn como_ref(p: &[(String, Valor)]) -> Vec<(&str, Valor)> {
    p.iter().map(|(c, v)| (c.as_str(), v.clone())).collect()
}

fn ejecucion(simular: bool) -> Ejecucion {
    if simular {
        Ejecucion::Simular
    } else {
        Ejecucion::Aplicar
    }
}

/// Quita del objeto `clave` del informe los campos ocultos.
fn ocultar(informe: &mut Value, clave: &str, e: &Escritor, v: &Vista) {
    if let Some(m) = informe.get_mut(clave).and_then(Value::as_object_mut) {
        m.retain(|c, _| v.nombre_visible(e.tabla(), c));
    }
}

/// Anota en la auditoría (si se escribió) el informe completo, y devuelve el
/// que ve el cliente.
fn terminar(
    estado: &Estado,
    cliente: &Cliente,
    e: &Escritor,
    v: &Vista,
    informe: Value,
    escrito: bool,
) -> Res<Json<Value>> {
    if escrito {
        let a = estado
            .auditoria
            .as_ref()
            .ok_or_else(|| ErrorApi::interno("escritura sin auditoría configurada"))?;
        a.anotar(&informe, Some(&cliente.nombre))?;
    }
    let mut informe = informe;
    ocultar(&mut informe, "cambios", e, v);
    ocultar(&mut informe, "valores", e, v);
    Ok(Json(informe))
}

/// Con campos ocultos, un registro que cambió no se explica: el motivo
/// podría nombrar un campo oculto y su valor.
fn sin_detalle_oculto(r: Res<Json<Value>>, v: &Vista, numero: u32) -> Res<Json<Value>> {
    match r {
        Err(err) if v.restringida() && err.codigo == "registro_cambio" => Err(ErrorApi::nuevo(
            StatusCode::CONFLICT,
            "registro_cambio",
            format!("el registro {numero} cambió; volver a leerlo"),
        )),
        otro => otro,
    }
}

pub(crate) async fn escribible(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
) -> Res<Json<Value>> {
    permitir_escritura(&estado, &cliente, &fuente)?;
    let nombre = format!("{fuente}.{tabla}");
    let f = fuente.clone();
    estado
        .con_escritor(&fuente, &tabla, move |_, e| {
            let v = Vista::nueva(&cliente, &f, e.tabla());
            let mut info = e.escribible();
            info["tabla"] = Value::String(nombre);
            for clave in ["obligatorios_alta", "campos_bloqueados"] {
                ocultar(&mut info, clave, e, &v);
            }
            if let Some(l) = info["campos_libres"].as_array_mut() {
                l.retain(|c| c.as_str().is_some_and(|c| v.nombre_visible(e.tabla(), c)));
            }
            Ok(Json(info))
        })
        .await
}

pub(crate) async fn agregar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Json(c): Json<CuerpoAlta>,
) -> Res<Json<Value>> {
    permitir_escritura(&estado, &cliente, &fuente)?;
    let nombre = format!("{fuente}.{tabla}");
    let f = fuente.clone();
    estado
        .con_escritor(&fuente, &tabla, move |estado, e| {
            e.identificar_cliente(cliente.nombre.clone());
            let v = Vista::nueva(&cliente, &f, e.tabla());
            let pares = valores(e, &v, &c.valores)?;
            let alta = e.agregar(&como_ref(&pares), ejecucion(c.simular))?;
            let informe = alta.informe(&nombre, !c.simular);
            terminar(estado, &cliente, e, &v, informe, alta.escrito)
        })
        .await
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

#[allow(clippy::too_many_arguments)]
async fn modificar(
    estado: Arc<Estado>,
    cliente: Arc<Cliente>,
    fuente: String,
    tabla: String,
    numero: u32,
    op: Operacion,
    nuevos: Map<String, Value>,
    si_coincide: Option<Map<String, Value>>,
    simular: bool,
) -> Res<Json<Value>> {
    permitir_escritura(&estado, &cliente, &fuente)?;
    if matches!(op, Operacion::Cambiar) && nuevos.is_empty() {
        return Err(ErrorApi::peticion("valores no puede estar vacío"));
    }
    let nombre = format!("{fuente}.{tabla}");
    let f = fuente.clone();
    estado
        .con_escritor(&fuente, &tabla, move |estado, e| {
            e.identificar_cliente(cliente.nombre.clone());
            let v = Vista::nueva(&cliente, &f, e.tabla());
            let r = (|| {
                let pares = valores(e, &v, &nuevos)?;
                let esperado = match &si_coincide {
                    Some(m) if !m.is_empty() => {
                        let c = valores(e, &v, m)?;
                        Some(e.coincide(numero, &como_ref(&c))?)
                    }
                    _ => None,
                };
                let ej = ejecucion(simular);
                let cambio = match op {
                    Operacion::Cambiar => {
                        e.cambiar(numero, &como_ref(&pares), esperado.as_ref(), ej)?
                    }
                    Operacion::Borrar => e.borrar(numero, esperado.as_ref(), ej)?,
                    Operacion::Recuperar => e.recuperar(numero, esperado.as_ref(), ej)?,
                };
                let informe = cambio.informe(&nombre, op.nombre(), !simular);
                terminar(estado, &cliente, e, &v, informe, cambio.escrito)
            })();
            sin_detalle_oculto(r, &v, numero)
        })
        .await
}

pub(crate) async fn cambiar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla, numero)): Path<(String, String, u32)>,
    Json(c): Json<CuerpoCambio>,
) -> Res<Json<Value>> {
    modificar(
        estado,
        cliente,
        fuente,
        tabla,
        numero,
        Operacion::Cambiar,
        c.valores,
        c.si_coincide,
        c.simular,
    )
    .await
}

pub(crate) async fn borrar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla, numero)): Path<(String, String, u32)>,
    c: Option<Json<CuerpoMarca>>,
) -> Res<Json<Value>> {
    let Json(c) = c.unwrap_or_default();
    modificar(
        estado,
        cliente,
        fuente,
        tabla,
        numero,
        Operacion::Borrar,
        Map::new(),
        c.si_coincide,
        c.simular,
    )
    .await
}

pub(crate) async fn recuperar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla, numero)): Path<(String, String, u32)>,
    c: Option<Json<CuerpoMarca>>,
) -> Res<Json<Value>> {
    let Json(c) = c.unwrap_or_default();
    modificar(
        estado,
        cliente,
        fuente,
        tabla,
        numero,
        Operacion::Recuperar,
        Map::new(),
        c.si_coincide,
        c.simular,
    )
    .await
}
