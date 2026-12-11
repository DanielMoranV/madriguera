//! Rutas de relaciones con fuentes sintéticas, sin red.

#[path = "../../madriguera/tests/comun/mod.rs"]
mod comun;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use comun::ConstructorDbf;
use http_body_util::BodyExt;
use madriguera::Configuracion;
use madriguera_servidor::config::{sha256_hex, SeccionServidor};
use madriguera_servidor::{app, Estado};
use serde_json::Value;
use tower::ServiceExt;

const TODO: &str = "mdg_prueba_todo";
const SOLO: &str = "mdg_prueba_solo";

fn tabla(dir: &Path, nombre: &str, campos: &[(&'static str, u8)], filas: &[(&[&str], bool)]) {
    let mut t = ConstructorDbf::vfp();
    for (c, largo) in campos {
        t = t.campo(c, b'C', *largo, 0);
    }
    for (valores, borrado) in filas {
        let v: Vec<&[u8]> = valores.iter().map(|x| x.as_bytes()).collect();
        t = t.registro(if *borrado { b'*' } else { b' ' }, &v);
    }
    t.escribir(dir, &format!("{nombre}.dbf"));
}

fn preparar() -> (tempfile::TempDir, Arc<Estado>) {
    let dir = tempfile::tempdir().unwrap();
    let ventas = dir.path().join("ventas");
    let otra = dir.path().join("otra");
    std::fs::create_dir_all(&ventas).unwrap();
    std::fs::create_dir_all(&otra).unwrap();
    tabla(
        &ventas,
        "pedidos",
        &[("NUM", 6), ("CLIENTE", 10)],
        &[(&["P1", "ANA"], false), (&["P2", "LUIS"], false)],
    );
    tabla(
        &ventas,
        "lineas",
        &[("NUM", 6), ("LIN", 2)],
        &[
            (&["P1", "1"], false),
            (&["P2", "1"], false),
            (&["P1", "2"], false),
            (&["P1", "3"], true),
        ],
    );
    tabla(&otra, "notas", &[("NUM", 6)], &[(&["P1"], false)]);
    let toml = format!(
        r#"
[fuentes.ventas]
ruta = "ventas"
[fuentes.otra]
ruta = "otra"

[[relacion]]
nombre = "pedido_lineas"
padre = "ventas.pedidos.NUM"
hija = "ventas.lineas.NUM"

[[relacion]]
nombre = "pedido_notas"
padre = "ventas.pedidos.NUM"
hija = "otra.notas.NUM"

[[relacion]]
nombre = "por_cliente"
padre = "ventas.pedidos.CLIENTE"
hija = "ventas.lineas.NUM"

[servidor]

[[servidor.clientes]]
nombre = "todo"
token_sha256 = "{}"
fuentes = ["ventas", "otra"]

[[servidor.clientes]]
nombre = "solo"
token_sha256 = "{}"
fuentes = ["ventas"]
[[servidor.clientes.restricciones]]
tabla = "ventas.pedidos"
ocultar = ["CLIENTE"]
"#,
        sha256_hex(TODO),
        sha256_hex(SOLO)
    );
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap();
    (dir, Estado::nuevo(fuentes, servidor))
}

async fn pedir(estado: &Arc<Estado>, ruta: &str, token: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .uri(ruta)
        .header("authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let r = app(Arc::clone(estado)).oneshot(req).await.unwrap();
    let s = r.status();
    let bytes = r.into_body().collect().await.unwrap().to_bytes();
    (s, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn nombres(v: &Value) -> Vec<String> {
    v["relaciones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["nombre"].as_str().unwrap().to_string())
        .collect()
}

fn recnos(g: &Value) -> Vec<u64> {
    g["registros"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["_recno"].as_u64().unwrap())
        .collect()
}

#[tokio::test]
async fn listar_segun_el_cliente() {
    let (_dir, e) = preparar();
    let ruta = "/fuentes/ventas/tablas/pedidos/relaciones";
    let (s, v) = pedir(&e, ruta, TODO).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(
        nombres(&v),
        ["pedido_lineas", "pedido_notas", "por_cliente"]
    );
    assert_eq!(v["relaciones"][0]["origen"], "declarada");
    assert_eq!(v["relaciones"][1]["hija"]["fuente"], "otra");
    // Sin acceso a `otra` ni a CLIENTE: solo la primera.
    let (_, v) = pedir(&e, ruta, SOLO).await;
    assert_eq!(nombres(&v), ["pedido_lineas"]);
    let (s, _) = pedir(&e, "/fuentes/ventas/tablas/no_existe/relaciones", TODO).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn hijos_y_padre() {
    let (_dir, e) = preparar();
    let base = "/fuentes/ventas/tablas";
    let (s, v) = pedir(&e, &format!("{base}/pedidos/registros/1/hijos"), TODO).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let grupos = v["grupos"].as_array().unwrap();
    assert_eq!(grupos.len(), 3);
    assert_eq!(grupos[0]["tabla"], "ventas.lineas");
    assert_eq!(grupos[0]["clave"], "P1");
    assert_eq!(recnos(&grupos[0]), [1, 3]);
    assert_eq!(grupos[0]["via"], "recorrido");
    assert_eq!(recnos(&grupos[1]), [1]);

    let (_, v) = pedir(
        &e,
        &format!("{base}/pedidos/registros/1/hijos?relacion=pedido_lineas&limite=1"),
        TODO,
    )
    .await;
    assert_eq!(v["grupos"][0]["total"], 2);
    assert_eq!(v["grupos"][0]["truncado"], true);

    // Al padre, sin el campo oculto.
    let (s, v) = pedir(&e, &format!("{base}/lineas/registros/3/padre"), SOLO).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let padre = &v["grupos"][0]["registros"][0];
    assert_eq!(padre["NUM"], "P1");
    assert!(padre.get("CLIENTE").is_none(), "{padre}");
}

#[tokio::test]
async fn relaciones_que_el_cliente_no_ve() {
    let (_dir, e) = preparar();
    let base = "/fuentes/ventas/tablas/pedidos/registros/1/hijos";
    for r in ["pedido_notas", "por_cliente", "no_existe"] {
        let (s, v) = pedir(&e, &format!("{base}?relacion={r}"), SOLO).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{r}: {v}");
        assert_eq!(v["error"], "relacion_inexistente", "{v}");
    }
    // Dirección equivocada: 400.
    let (s, v) = pedir(
        &e,
        "/fuentes/ventas/tablas/pedidos/registros/1/padre?relacion=pedido_lineas",
        TODO,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
}
