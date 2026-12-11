//! Relaciones entre tablas: listarlas y navegar de un registro a sus hijos o
//! a su padre.
//!
//! Un cliente solo ve una relación si tiene acceso a las fuentes de los dos
//! extremos y ninguna de las dos claves usa un campo que tenga oculto (la
//! clave del registro de partida se devuelve, y la búsqueda revelaría su
//! valor). Una relación que no ve no existe para él.

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use madriguera::expr::Expresion;
use madriguera::relaciones::{Extremo, Origen, Relacion};
use madriguera::Direccion;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::api::{permitir, registro_json, seleccion, via_json, Cli, Res};
use crate::config::Cliente;
use crate::error::ErrorApi;
use crate::estado::{nombre_valido, Estado};
use crate::vista::Vista;

fn extremo_json(e: &Extremo) -> Value {
    json!({ "fuente": e.fuente, "tabla": e.tabla, "clave": e.clave, "tag": e.tag })
}

fn relacion_json(r: &Relacion) -> Value {
    let mut v = json!({
        "nombre": r.nombre,
        "padre": extremo_json(&r.padre),
        "hija": extremo_json(&r.hija),
        "origen": r.origen.nombre(),
    });
    if let Origen::Dbc { riinfo } = &r.origen {
        v["riinfo"] = json!(riinfo);
    }
    v
}

/// Si el cliente puede ver el extremo: acceso a la fuente y clave sin
/// campos ocultos (si no se puede abrir la tabla o compilar la clave, no se
/// sabe qué usa: no lo ve).
fn extremo_visible(estado: &Estado, cliente: &Cliente, e: &Extremo) -> bool {
    if !cliente.puede(&e.fuente) {
        return false;
    }
    let Ok(t) = estado.tabla(&e.fuente, &e.tabla) else {
        return false;
    };
    let v = Vista::nueva(cliente, &e.fuente, &t);
    if !v.restringida() {
        return true;
    }
    match Expresion::compilar(&e.clave, t.cabecera(), t.codepage()) {
        Ok(x) => x
            .campos_usados(t.cabecera())
            .iter()
            .all(|n| v.nombre_visible(&t, n)),
        Err(_) => false,
    }
}

fn visible(estado: &Estado, cliente: &Cliente, r: &Relacion) -> bool {
    extremo_visible(estado, cliente, &r.padre) && extremo_visible(estado, cliente, &r.hija)
}

/// Relaciones de la tabla que el cliente puede ver.
fn visibles(estado: &Estado, cliente: &Cliente, fuente: &str, tabla: &str) -> Res<Vec<Relacion>> {
    if !nombre_valido(tabla) {
        return Err(ErrorApi::peticion(format!(
            "nombre de tabla no válido: {tabla:?}"
        )));
    }
    // La tabla tiene que existir, como en el resto de rutas.
    estado.tabla(fuente, tabla)?;
    Ok(estado
        .fuentes
        .relaciones_de(&format!("{fuente}.{tabla}"))?
        .into_iter()
        .filter(|r| visible(estado, cliente, r))
        .collect())
}

pub(crate) async fn relaciones(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    estado
        .bloqueante(move |estado| {
            let rels = visibles(estado, &cliente, &fuente, &tabla)?;
            Ok(Json(json!({
                "relaciones": rels.iter().map(relacion_json).collect::<Vec<_>>(),
            })))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParamsRelacionados {
    relacion: Option<String>,
    limite: Option<usize>,
    campos: Option<String>,
}

pub(crate) async fn hijos(
    estado: State<Arc<Estado>>,
    cliente: Cli,
    ruta: Path<(String, String, u32)>,
    p: Query<ParamsRelacionados>,
) -> Res<Json<Value>> {
    relacionados(estado, cliente, ruta, p, Direccion::Hijos).await
}

pub(crate) async fn padre(
    estado: State<Arc<Estado>>,
    cliente: Cli,
    ruta: Path<(String, String, u32)>,
    p: Query<ParamsRelacionados>,
) -> Res<Json<Value>> {
    relacionados(estado, cliente, ruta, p, Direccion::Padre).await
}

async fn relacionados(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla, numero)): Path<(String, String, u32)>,
    Query(p): Query<ParamsRelacionados>,
    direccion: Direccion,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let maximo = estado.servidor.max_registros;
    let limite = p.limite.unwrap_or(maximo.min(1000));
    if limite == 0 || limite > maximo {
        return Err(ErrorApi::peticion(format!(
            "limite debe estar entre 1 y {maximo}"
        )));
    }
    estado
        .bloqueante(move |estado| {
            let calificado = format!("{fuente}.{tabla}");
            let sirve = |r: &Relacion| match direccion {
                Direccion::Hijos => {
                    r.padre.fuente == fuente && r.padre.tabla.eq_ignore_ascii_case(&tabla)
                }
                Direccion::Padre => {
                    r.hija.fuente == fuente && r.hija.tabla.eq_ignore_ascii_case(&tabla)
                }
            };
            let rels = visibles(estado, &cliente, &fuente, &tabla)?;
            let elegidas: Vec<&Relacion> = match &p.relacion {
                Some(n) => {
                    let r = rels
                        .iter()
                        .find(|r| r.nombre.eq_ignore_ascii_case(n))
                        .ok_or_else(|| {
                            ErrorApi::nuevo(
                                StatusCode::NOT_FOUND,
                                "relacion_inexistente",
                                format!("no existe la relación {n} en {calificado}"),
                            )
                        })?;
                    vec![r]
                }
                None => rels.iter().filter(|r| sirve(r)).collect(),
            };
            let mut grupos = Vec::new();
            for r in elegidas {
                let g = estado
                    .fuentes
                    .relacionados(&calificado, numero, direccion, Some(&r.nombre))?
                    .pop()
                    .ok_or_else(|| ErrorApi::interno("relación sin resultado"))?;
                let destino = match direccion {
                    Direccion::Hijos => &r.hija,
                    Direccion::Padre => &r.padre,
                };
                let t = estado.tabla(&destino.fuente, &destino.tabla)?;
                let v = Vista::nueva(&cliente, &destino.fuente, &t);
                let sel = seleccion(&t, &v, p.campos.as_deref())?;
                let total = g.busqueda.registros.len();
                let registros: Vec<Value> = g
                    .busqueda
                    .registros
                    .iter()
                    .take(limite)
                    .map(|reg| registro_json(&t, reg, sel.as_deref()))
                    .collect();
                let (via, tag, motivo) = via_json(&g.busqueda.via);
                grupos.push(json!({
                    "relacion": relacion_json(r),
                    "tabla": g.tabla,
                    "clave": g.clave,
                    "via": via,
                    "tag": tag,
                    "motivo": motivo,
                    "total": total,
                    "truncado": total > limite,
                    "registros": registros,
                }));
            }
            Ok(Json(json!({ "recno": numero, "grupos": grupos })))
        })
        .await
}
