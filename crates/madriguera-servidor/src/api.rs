//! Rutas HTTP. Todas las respuestas son JSON.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use madriguera::dbf::Registro;
use madriguera::expr::Tipo;
use madriguera::indice::{valor_desde_texto, TagIndice};
use madriguera::{Criterio, ModoBusqueda, Sobre, Tabla, Valor, Via};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::config::Cliente;
use crate::error::ErrorApi;
use crate::escritura;
use crate::estado::Estado;
use crate::vista::Vista;

pub(crate) type Res<T> = Result<T, ErrorApi>;

/// Router completo de la API.
pub fn app(estado: Arc<Estado>) -> Router {
    let protegidas = Router::new()
        .route("/fuentes", get(fuentes))
        .route("/fuentes/{fuente}/tablas", get(tablas))
        .route("/fuentes/{fuente}/tablas/{tabla}", get(info_tabla))
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros",
            get(registros).post(escritura::agregar),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros/{numero}",
            get(registro).patch(escritura::cambiar),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros/{numero}/borrar",
            post(escritura::borrar),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros/{numero}/recuperar",
            post(escritura::recuperar),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/escribible",
            get(escritura::escribible),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/buscar",
            get(buscar).post(buscar_varios),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/relaciones",
            get(crate::relaciones::relaciones),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros/{numero}/hijos",
            get(crate::relaciones::hijos),
        )
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/registros/{numero}/padre",
            get(crate::relaciones::padre),
        )
        .route("/fuentes/{fuente}/tablas/{tabla}/indices", get(indices))
        .route("/fuentes/{fuente}/tablas/{tabla}/validar", get(validar))
        .route(
            "/fuentes/{fuente}/tablas/{tabla}/exportar",
            get(crate::exportar::exportar),
        )
        .layer(middleware::from_fn_with_state(
            Arc::clone(&estado),
            autenticar,
        ));
    Router::new()
        .route("/salud", get(salud))
        .merge(protegidas)
        .fallback(|| async {
            ErrorApi::nuevo(
                StatusCode::NOT_FOUND,
                "ruta_inexistente",
                "ruta inexistente",
            )
        })
        .layer(middleware::from_fn(registrar))
        .with_state(estado)
}

// ------------------------------------------------------------- middleware

/// Nombre del cliente, para el registro de peticiones.
#[derive(Clone)]
struct NombreCliente(String);

async fn autenticar(State(estado): State<Arc<Estado>>, mut req: Request, next: Next) -> Response {
    let cliente = if estado.servidor.sin_autenticacion {
        Cliente {
            nombre: "local".into(),
            token_sha256: String::new(),
            fuentes: vec!["*".into()],
            restricciones: Vec::new(),
            escribir: Vec::new(),
        }
    } else {
        let token = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim);
        match token.and_then(|t| estado.servidor.autenticar(t)) {
            Some(c) => c.clone(),
            None => {
                let mut r = ErrorApi::nuevo(
                    StatusCode::UNAUTHORIZED,
                    "no_autenticado",
                    "falta el token o no es válido (cabecera Authorization: Bearer <token>)",
                )
                .into_response();
                r.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    header::HeaderValue::from_static("Bearer"),
                );
                return r;
            }
        }
    };
    let nombre = NombreCliente(cliente.nombre.clone());
    req.extensions_mut().insert(Arc::new(cliente));
    let mut r = next.run(req).await;
    r.extensions_mut().insert(nombre);
    r
}

/// Una línea por petición en el registro. No se registran los parámetros de la
/// consulta: pueden contener datos personales (documentos, nombres).
async fn registrar(req: Request, next: Next) -> Response {
    let inicio = Instant::now();
    let metodo = req.method().clone();
    let ruta = req.uri().path().to_string();
    let r = next.run(req).await;
    let cliente = r
        .extensions()
        .get::<NombreCliente>()
        .map_or("-", |n| n.0.as_str());
    crate::bitacora::escribir(format_args!(
        "{cliente} {metodo} {ruta} {} {:.1?}",
        r.status().as_u16(),
        inicio.elapsed()
    ));
    r
}

pub(crate) fn permitir(estado: &Estado, cliente: &Cliente, fuente: &str) -> Res<()> {
    if estado.fuentes.fuente(fuente).is_err() {
        return Err(ErrorApi::nuevo(
            StatusCode::NOT_FOUND,
            "fuente_inexistente",
            format!("no existe la fuente {fuente}"),
        ));
    }
    if !cliente.puede(fuente) {
        return Err(ErrorApi::nuevo(
            StatusCode::FORBIDDEN,
            "sin_permiso",
            format!(
                "el cliente {} no tiene acceso a la fuente {fuente}",
                cliente.nombre
            ),
        ));
    }
    Ok(())
}

pub(crate) type Cli = Extension<Arc<Cliente>>;

// ------------------------------------------------------------- utilidades

/// Booleano de la query string: `true`/`false`, y también `1`/`0` (lo que
/// envía PHP con `http_build_query`) y `si`/`no`.
pub(crate) fn booleano<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let t = String::deserialize(d)?;
    match t.to_ascii_lowercase().as_str() {
        "true" | "1" | "si" | "sí" => Ok(true),
        "false" | "0" | "no" | "" => Ok(false),
        _ => Err(serde::de::Error::custom(format!(
            "booleano no válido: {t:?}"
        ))),
    }
}

/// Campos elegidos (`?campos=A,B`), como índices de `Esquema::campos()`.
/// Sin `campos`, todos los visibles (`None` si no hay ninguno oculto). Un
/// campo oculto se trata como inexistente.
pub(crate) fn seleccion(t: &Tabla, v: &Vista, campos: Option<&str>) -> Res<Option<Vec<usize>>> {
    let Some(campos) = campos.filter(|c| !c.trim().is_empty()) else {
        return Ok(v.restringida().then(|| v.visibles()));
    };
    let todos = t.esquema().campos();
    campos
        .split(',')
        .map(|n| {
            let n = n.trim();
            todos
                .iter()
                .position(|c| c.nombre.eq_ignore_ascii_case(n))
                .filter(|&i| v.campo_visible(i))
                .ok_or_else(|| ErrorApi::peticion(format!("no existe el campo {n}")))
        })
        .collect::<Res<Vec<_>>>()
        .map(Some)
}

pub(crate) fn registro_json(t: &Tabla, r: &Registro, sel: Option<&[usize]>) -> Value {
    let mut m = Map::new();
    m.insert("_recno".into(), r.numero.into());
    m.insert("_deleted".into(), r.borrado.into());
    let campos = t.esquema().campos();
    let mut poner = |i: usize| {
        if let (Some(c), Some(v)) = (campos.get(i), r.valores.get(i)) {
            m.insert(
                c.nombre.clone(),
                serde_json::to_value(v).unwrap_or(Value::Null),
            );
        }
    };
    match sel {
        Some(s) => s.iter().copied().for_each(&mut poner),
        None => (0..campos.len()).for_each(&mut poner),
    }
    Value::Object(m)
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

fn tag_json(tag: &TagIndice) -> Value {
    json!({
        "nombre": tag.nombre(),
        "expresion": tag.tag.expresion,
        "filtro": tag.tag.filtro,
        "longitud_clave": tag.tag.longitud_clave,
        "tipo": tag.expresion.as_ref().ok().map(|e| letra_tipo(e.tipo())),
        "unico": tag.tag.es_unico(),
        "descendente": tag.tag.descendente,
        "utilizable": tag.uso_automatico().is_ok(),
        "motivo": tag.uso_automatico().err(),
    })
}

/// Tags del índice que no revelan campos ocultos.
fn tags_visibles(t: &Tabla, v: &Vista) -> Res<Vec<Value>> {
    Ok(match t.indice_compartido()? {
        Some(i) => i
            .tags()
            .iter()
            .filter(|tag| v.tag_visible(t, tag))
            .map(tag_json)
            .collect(),
        None => Vec::new(),
    })
}

fn modo(texto: Option<&str>) -> Res<ModoBusqueda> {
    Ok(match texto.unwrap_or("auto") {
        "auto" => ModoBusqueda::Auto,
        "indice" => ModoBusqueda::Indice,
        "verificar" => ModoBusqueda::Verificar,
        "recorrido" => ModoBusqueda::Recorrido,
        otro => {
            return Err(ErrorApi::peticion(format!(
                "modo {otro:?}: usar auto, indice, verificar o recorrido"
            )))
        }
    })
}

pub(crate) fn via_json(via: &Via) -> (Value, Value, Value) {
    match via {
        Via::Indice { tag } => (json!("indice"), json!(tag), Value::Null),
        Via::Verificada { tag } => (json!("verificada"), json!(tag), Value::Null),
        Via::Recorrido { motivo } => (json!("recorrido"), Value::Null, json!(motivo)),
    }
}

/// `campo` o `tag`, uno solo.
fn sobre<'a>(campo: Option<&'a str>, tag: Option<&'a str>) -> Res<Sobre<'a>> {
    match (campo, tag) {
        (Some(c), None) => Ok(Sobre::Campo(c)),
        (None, Some(t)) => Ok(Sobre::Tag(t)),
        _ => Err(ErrorApi::peticion("indicar campo o tag (uno de los dos)")),
    }
}

// ------------------------------------------------------------- rutas

async fn salud(State(estado): State<Arc<Estado>>) -> Json<Value> {
    Json(json!({
        "estado": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "tablas_abiertas": estado.abiertas(),
    }))
}

async fn fuentes(State(estado): State<Arc<Estado>>, Extension(cliente): Cli) -> Json<Value> {
    let lista: Vec<Value> = estado
        .fuentes
        .fuentes()
        .filter(|f| cliente.puede(f.nombre))
        .map(|f| {
            json!({
                "nombre": f.nombre,
                "modo": f.def.modo.nombre(),
                "prueba_de": f.def.prueba_de,
                "permisos": f.def.permisos.iter().map(|(t, ops)| {
                    (t.clone(), json!(ops.iter().map(|o| o.nombre()).collect::<Vec<_>>()))
                }).collect::<serde_json::Map<_, _>>(),
            })
        })
        .collect();
    Json(json!({ "fuentes": lista }))
}

async fn tablas(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path(fuente): Path<String>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let nombres = estado
        .bloqueante(move |e| Ok(e.fuentes.fuente(&fuente)?.tablas()?))
        .await?;
    Ok(Json(json!({ "tablas": nombres })))
}

async fn info_tabla(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let d = t.diagnostico();
            let indices = tags_visibles(t, &v)?;
            let nombre = t
                .ruta()
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned());
            Ok(Json(json!({
                "fuente": f,
                "tabla": nombre,
                "registros": t.len(),
                "codepage": t.codepage().to_string(),
                "campos": t.esquema().campos().iter().enumerate()
                    .filter(|(i, _)| v.campo_visible(*i)).map(|(_, c)| json!({
                    "nombre": c.nombre,
                    "tipo": c.tipo.letra().to_string(),
                    "longitud": c.longitud,
                    "decimales": c.decimales,
                    "admite_nulo": c.admite_nulo(),
                    "binario": c.es_binario(),
                })).collect::<Vec<_>>(),
                "diagnostico": {
                    "registros_fisicos": d.registros_fisicos,
                    "registros_cabecera": d.registros_cabecera,
                    "consistente": d.consistente(),
                    "anomalias": d.anomalias,
                },
                "indices": indices,
            })))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamsRegistros {
    desde: Option<u32>,
    limite: Option<usize>,
    #[serde(default, deserialize_with = "booleano")]
    sin_borrados: bool,
    campos: Option<String>,
}

async fn registros(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Query(p): Query<ParamsRegistros>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let maximo = estado.servidor.max_registros;
    let limite = p.limite.unwrap_or(100);
    if limite == 0 || limite > maximo {
        return Err(ErrorApi::peticion(format!(
            "limite debe estar entre 1 y {maximo}"
        )));
    }
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let sel = seleccion(t, &v, p.campos.as_deref())?;
            let mut recorrido = t.recorrer().desde(p.desde.unwrap_or(1).max(1));
            if p.sin_borrados {
                recorrido = recorrido.sin_borrados();
            }
            let leidos = recorrido.take(limite).collect::<Result<Vec<_>, _>>()?;
            let siguiente = match leidos.last() {
                Some(u) if leidos.len() == limite && u.numero < t.len() => Some(u.numero + 1),
                _ => None,
            };
            let lista: Vec<Value> = leidos
                .iter()
                .map(|r| registro_json(t, r, sel.as_deref()))
                .collect();
            Ok(Json(json!({
                "total_tabla": t.len(),
                "siguiente": siguiente,
                "registros": lista,
            })))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamsRegistro {
    campos: Option<String>,
}

async fn registro(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla, numero)): Path<(String, String, u32)>,
    Query(p): Query<ParamsRegistro>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let sel = seleccion(t, &v, p.campos.as_deref())?;
            let r = t.registro(numero)?;
            Ok(Json(registro_json(t, &r, sel.as_deref())))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamsBuscar {
    campo: Option<String>,
    tag: Option<String>,
    valor: Option<String>,
    desde: Option<String>,
    hasta: Option<String>,
    prefijo: Option<String>,
    modo: Option<String>,
    limite: Option<usize>,
    #[serde(default, deserialize_with = "booleano")]
    sin_borrados: bool,
    campos: Option<String>,
}

async fn buscar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Query(p): Query<ParamsBuscar>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let maximo = estado.servidor.max_registros;
    let limite = p.limite.unwrap_or(maximo.min(1000));
    if limite == 0 || limite > maximo {
        return Err(ErrorApi::peticion(format!(
            "limite debe estar entre 1 y {maximo}"
        )));
    }
    let modo = modo(p.modo.as_deref())?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let sobre = sobre(p.campo.as_deref(), p.tag.as_deref())?;
            v.comprobar(t, sobre)?;
            let sel = seleccion(t, &v, p.campos.as_deref())?;
            let rango = p.desde.is_some() || p.hasta.is_some();
            let criterio = match (p.valor, rango, p.prefijo) {
                (None, false, Some(pre)) => Criterio::Prefijo(pre),
                (Some(v), false, None) => {
                    Criterio::Igual(valor_desde_texto(t.tipo_busqueda(sobre)?, &v)?)
                }
                (None, true, None) => {
                    let tipo = t.tipo_busqueda(sobre)?;
                    let extremo = |x: Option<String>| -> Res<Option<Valor>> {
                        Ok(match x.filter(|s| !s.is_empty()) {
                            Some(s) => Some(valor_desde_texto(tipo, &s)?),
                            None => None,
                        })
                    };
                    Criterio::Rango {
                        desde: extremo(p.desde)?,
                        hasta: extremo(p.hasta)?,
                    }
                }
                _ => {
                    return Err(ErrorApi::peticion(
                        "indicar uno de: valor, prefijo o desde/hasta",
                    ))
                }
            };
            let b = t.buscar(sobre, &criterio, modo)?;
            let encontrados: Vec<&Registro> = b
                .registros
                .iter()
                .filter(|r| !(p.sin_borrados && r.borrado))
                .collect();
            let total = encontrados.len();
            let lista: Vec<Value> = encontrados
                .iter()
                .take(limite)
                .map(|r| registro_json(t, r, sel.as_deref()))
                .collect();
            let (via, tag, motivo) = via_json(&b.via);
            Ok(Json(json!({
                "via": via,
                "tag": tag,
                "motivo": motivo,
                "total": total,
                "truncado": total > limite,
                "registros": lista,
            })))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CuerpoBuscarVarios {
    campo: Option<String>,
    tag: Option<String>,
    valores: Vec<Value>,
    modo: Option<String>,
    #[serde(default)]
    sin_borrados: bool,
    campos: Option<Vec<String>>,
}

/// Un valor JSON como valor de búsqueda del tipo de la expresión.
fn valor_json(tipo: Tipo, v: &Value) -> Res<Valor> {
    match (v, tipo) {
        (Value::String(s), _) => Ok(valor_desde_texto(tipo, s)?),
        (Value::Number(n), Tipo::Numerico) => Ok(valor_desde_texto(tipo, &n.to_string())?),
        (Value::Bool(b), Tipo::Logico) => Ok(Valor::Logico(*b)),
        (otro, _) => Err(ErrorApi::peticion(format!(
            "valor {otro} no válido para una expresión de tipo {}; \
             enviar textos (los códigos y documentos siempre como texto)",
            letra_tipo(tipo)
        ))),
    }
}

/// Varias igualdades sobre el mismo campo en una sola petición (por
/// ejemplo, los documentos de una página de resultados).
async fn buscar_varios(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Json(c): Json<CuerpoBuscarVarios>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let maximo_valores = estado.servidor.max_valores;
    if c.valores.is_empty() || c.valores.len() > maximo_valores {
        return Err(ErrorApi::peticion(format!(
            "valores debe tener entre 1 y {maximo_valores} elementos"
        )));
    }
    let maximo = estado.servidor.max_registros;
    let modo = modo(c.modo.as_deref())?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let sobre = sobre(c.campo.as_deref(), c.tag.as_deref())?;
            v.comprobar(t, sobre)?;
            let campos = c.campos.map(|l| l.join(","));
            let sel = seleccion(t, &v, campos.as_deref())?;
            let tipo = t.tipo_busqueda(sobre)?;
            let mut resultados = Vec::with_capacity(c.valores.len());
            let mut devueltos = 0usize;
            let mut truncado = false;
            for original in &c.valores {
                let valor = valor_json(tipo, original)?;
                let b = t.buscar(sobre, &Criterio::Igual(valor), modo)?;
                let mut lista = Vec::new();
                for r in b
                    .registros
                    .iter()
                    .filter(|r| !(c.sin_borrados && r.borrado))
                {
                    if devueltos == maximo {
                        truncado = true;
                        break;
                    }
                    lista.push(registro_json(t, r, sel.as_deref()));
                    devueltos += 1;
                }
                let (via, tag, motivo) = via_json(&b.via);
                resultados.push(json!({
                    "valor": original,
                    "via": via,
                    "tag": tag,
                    "motivo": motivo,
                    "registros": lista,
                }));
            }
            Ok(Json(json!({
                "truncado": truncado,
                "resultados": resultados,
            })))
        })
        .await
}

async fn indices(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            Ok(Json(json!({ "indices": tags_visibles(t, &v)? })))
        })
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamsValidar {
    tag: Option<String>,
    detalle: Option<usize>,
}

/// Lee el índice y la tabla completos: es una operación de diagnóstico.
async fn validar(
    State(estado): State<Arc<Estado>>,
    Extension(cliente): Cli,
    Path((fuente, tabla)): Path<(String, String)>,
    Query(p): Query<ParamsValidar>,
) -> Res<Json<Value>> {
    permitir(&estado, &cliente, &fuente)?;
    let f = fuente.clone();
    estado
        .con_tabla(&fuente, &tabla, move |t| {
            let v = Vista::nueva(&cliente, &f, t);
            let indice = t.indice_compartido()?.ok_or_else(|| {
                ErrorApi::nuevo(
                    StatusCode::NOT_FOUND,
                    "sin_indice",
                    "la tabla no tiene índice CDX estructural",
                )
            })?;
            let tags: Vec<&TagIndice> = match &p.tag {
                Some(n) => vec![indice
                    .tag(n)
                    .filter(|tag| v.tag_visible(t, tag))
                    .ok_or_else(|| {
                        ErrorApi::nuevo(
                            StatusCode::NOT_FOUND,
                            "tag_inexistente",
                            format!("no existe el tag {n}"),
                        )
                    })?],
                None => indice
                    .tags()
                    .iter()
                    .filter(|tag| v.tag_visible(t, tag))
                    .collect(),
            };
            let mut informes = Vec::new();
            for tag in tags {
                let i = indice.validar(t, tag, p.detalle.unwrap_or(10).min(100))?;
                informes.push(json!({
                    "tag": i.tag,
                    "expresion": tag.tag.expresion,
                    "correcto": i.correcto(),
                    "no_validable": i.no_validable,
                    "entradas": i.entradas,
                    "correctas": i.correctas,
                    "discrepancias": i.discrepancias,
                    "fuera_de_orden": i.fuera_de_orden,
                    "fuera_de_tabla": i.fuera_de_tabla,
                    "registros_repetidos": i.registros_repetidos,
                    "claves_repetidas": i.claves_repetidas,
                    "registros_ausentes": i.registros_ausentes,
                    "ejemplos_ausentes": i.ejemplos_ausentes,
                    "ausentes_no_comprobados": i.ausentes_no_comprobados,
                    "detalle": i.detalle.iter().map(|d| json!({
                        "registro": d.registro,
                        "clave_indice": hex(&d.clave_indice),
                        "clave_calculada": d.clave_calculada.as_ref().ok().map(|k| hex(k)),
                        "error": d.clave_calculada.as_ref().err(),
                    })).collect::<Vec<_>>(),
                }));
            }
            Ok(Json(json!({ "informes": informes })))
        })
        .await
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
