//! Rutas de escritura sobre una fuente de pruebas sintética, sin red.

#[path = "../../madriguera/tests/comun/mod.rs"]
mod comun;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use comun::cdx::{ConstructorCdx, TagDef};
use comun::ConstructorDbf;
use http_body_util::BodyExt;
use madriguera::cdx::clave::doble_ordenable;
use madriguera::dbf::TABLA_CDX;
use madriguera::Configuracion;
use madriguera_servidor::config::{sha256_hex, SeccionServidor};
use madriguera_servidor::{app, Estado};
use serde_json::{json, Value};
use tower::ServiceExt;

const APP: &str = "mdg_prueba_app";
const LECTOR: &str = "mdg_prueba_lector";
const OCULTO: &str = "mdg_prueba_oculto";

const BASE: &str = "/fuentes/pruebas/tablas/docs";

/// 10 registros con índice en los tres campos; el 3 borrado.
fn tabla(dir: &Path) {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 10, 0)
        .campo("IMPORTE", b'N', 10, 2)
        .campo("NOMBRE", b'C', 12, 0);
    t.flags = TABLA_CDX;
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 10, b' ');
    let mut imp = TagDef::nuevo("IMPORTE", "IMPORTE", 8, 0);
    let mut nom = TagDef::nuevo("NOMBRE", "UPPER(NOMBRE)", 12, b' ');
    for i in 1..=10u32 {
        let d = format!("{:010}", 1000 + i);
        let importe = f64::from(i) * 2.5;
        t = t.registro(
            if i == 3 { b'*' } else { b' ' },
            &[d.as_bytes(), format!("{importe:>10.2}").as_bytes(), b"ana"],
        );
        doc = doc.entrada(d.as_bytes(), i);
        imp = imp.entrada(&doble_ordenable(importe), i);
        nom = nom.entrada(b"ANA", i);
    }
    t.escribir(dir, "DOCS.DBF");
    ConstructorCdx::nuevo(5)
        .tag(doc)
        .tag(imp)
        .tag(nom)
        .escribir(dir, "DOCS.CDX");
}

fn config(servidor: &str, clientes: &str) -> String {
    format!(
        r#"
[fuentes.clinica]
ruta = "clinica"
[fuentes.pruebas]
ruta = "pruebas"
modo = "escritura"
prueba_de = "clinica"

[servidor]
{servidor}

[[servidor.clientes]]
nombre = "app"
token_sha256 = "{}"
fuentes = ["clinica", "pruebas"]
escribir = ["pruebas"]

[[servidor.clientes]]
nombre = "lector"
token_sha256 = "{}"
fuentes = ["pruebas"]

[[servidor.clientes]]
nombre = "oculto"
token_sha256 = "{}"
fuentes = ["pruebas"]
escribir = ["pruebas"]
[[servidor.clientes.restricciones]]
tabla = "pruebas.docs"
ocultar = ["NOMBRE"]
{clientes}
"#,
        sha256_hex(APP),
        sha256_hex(LECTOR),
        sha256_hex(OCULTO)
    )
}

struct Prueba {
    dir: tempfile::TempDir,
    estado: Arc<Estado>,
}

fn carpetas() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("clinica")).unwrap();
    std::fs::create_dir_all(dir.path().join("pruebas")).unwrap();
    tabla(&dir.path().join("pruebas"));
    dir
}

fn preparar() -> Prueba {
    let dir = carpetas();
    let toml = config(r#"auditoria = "auditoria.jsonl""#, "");
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap();
    Prueba {
        estado: Estado::nuevo(fuentes, servidor),
        dir,
    }
}

fn error_config(servidor: &str, clientes: &str) -> String {
    let dir = carpetas();
    let toml = config(servidor, clientes);
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap_err()
}

impl Prueba {
    async fn pedir(
        &self,
        metodo: &str,
        ruta: &str,
        token: &str,
        cuerpo: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(metodo)
            .uri(ruta)
            .header("authorization", format!("Bearer {token}"));
        let body = match cuerpo {
            Some(c) => {
                req = req.header("content-type", "application/json");
                Body::from(c.to_string())
            }
            None => Body::empty(),
        };
        let r = app(Arc::clone(&self.estado))
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let estado = r.status();
        let bytes = r.into_body().collect().await.unwrap().to_bytes();
        (
            estado,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    fn auditoria(&self) -> Vec<Value> {
        let ruta: PathBuf = self.dir.path().join("auditoria.jsonl");
        std::fs::read_to_string(ruta)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    async fn indice_correcto(&self) -> bool {
        let (s, v) = self
            .pedir("GET", &format!("{BASE}/validar"), APP, None)
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["informes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["correcto"] == true)
    }
}

#[tokio::test]
async fn cambiar_registro() {
    let p = preparar();
    let (s, v) = p
        .pedir(
            "PATCH",
            &format!("{BASE}/registros/2"),
            APP,
            Some(json!({"valores": {"importe": 12.5, "NOMBRE": "Eva"}})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["escrito"], true);
    assert_eq!(v["tabla"], "pruebas.docs");
    assert_eq!(v["cambios"]["IMPORTE"]["despues"], "12.5");
    assert_eq!(v["cambios"]["NOMBRE"]["antes"], "ana");

    let (_, r) = p
        .pedir("GET", &format!("{BASE}/registros/2"), APP, None)
        .await;
    assert_eq!(r["NOMBRE"], "Eva");
    assert!(p.indice_correcto().await);

    let a = p.auditoria();
    assert_eq!(a.len(), 1);
    assert_eq!(a[0]["cliente"], "app");
    assert_eq!(a[0]["operacion"], "cambiar");
    assert_eq!(a[0]["recno"], 2);
}

#[tokio::test]
async fn simular_no_escribe_ni_anota() {
    let p = preparar();
    let ruta = p.dir.path().join("pruebas").join("DOCS.DBF");
    let antes = std::fs::read(&ruta).unwrap();
    let (s, v) = p
        .pedir(
            "PATCH",
            &format!("{BASE}/registros/2"),
            APP,
            Some(json!({"valores": {"NOMBRE": "Eva"}, "simular": true})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["escrito"], false);
    assert_eq!(v["aplicar"], false);
    assert_eq!(v["cambios"]["NOMBRE"]["despues"], "Eva");
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
    assert!(p.auditoria().is_empty());
}

#[tokio::test]
async fn alta_baja_y_recuperacion() {
    let p = preparar();
    let (s, v) = p
        .pedir(
            "POST",
            &format!("{BASE}/registros"),
            APP,
            Some(json!({"valores": {"NUM_DOC": "0000002000", "IMPORTE": "7", "NOMBRE": "Luz"}})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["recno"], 11);
    assert_eq!(v["valores"]["NOMBRE"], "Luz");
    let (_, r) = p
        .pedir("GET", &format!("{BASE}/registros/11"), APP, None)
        .await;
    assert_eq!(r["NUM_DOC"], "0000002000");

    // Sin cuerpo.
    let (s, v) = p
        .pedir("POST", &format!("{BASE}/registros/4/borrar"), APP, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["borrado"], json!({"antes": false, "despues": true}));
    assert_eq!(v["cascada"], json!([]));
    let (s, v) = p
        .pedir(
            "POST",
            &format!("{BASE}/registros/4/recuperar"),
            APP,
            Some(json!({})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["borrado"]["despues"], false);
    assert!(p.indice_correcto().await);
    let ops: Vec<Value> = p
        .auditoria()
        .iter()
        .map(|l| l["operacion"].clone())
        .collect();
    assert_eq!(ops, ["agregar", "borrar", "recuperar"]);

    let (s, v) = p
        .pedir("POST", &format!("{BASE}/registros/999/borrar"), APP, None)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
}

#[tokio::test]
async fn si_coincide() {
    let p = preparar();
    let ruta = format!("{BASE}/registros/2");
    let (s, v) = p
        .pedir(
            "PATCH",
            &ruta,
            APP,
            Some(json!({"valores": {"NOMBRE": "Eva"}, "si_coincide": {"NOMBRE": "otro"}})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"], "registro_cambio");
    let (s, v) = p
        .pedir(
            "PATCH",
            &ruta,
            APP,
            Some(json!({"valores": {"NOMBRE": "Eva"}, "si_coincide": {"NOMBRE": "ana", "IMPORTE": 5}})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, _) = p
        .pedir(
            "POST",
            &format!("{BASE}/registros/2/borrar"),
            APP,
            Some(json!({"si_coincide": {"NOMBRE": "ana"}})),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test]
async fn errores_de_peticion() {
    let p = preparar();
    let ruta = format!("{BASE}/registros/2");
    let casos = [
        (json!({"valores": {"IMPORTE": "doce"}}), "valor_no_valido"),
        (json!({"valores": {"IMPORTE": 1e12}}), "valor_no_valido"),
        (json!({"valores": {"IMPORTE": [1]}}), "valor_no_valido"),
        (json!({"valores": {"NOEXISTE": 1}}), "busqueda_invalida"),
        (json!({"valores": {}}), "peticion_invalida"),
    ];
    for (cuerpo, codigo) in casos {
        let (s, v) = p.pedir("PATCH", &ruta, APP, Some(cuerpo.clone())).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{cuerpo} → {v}");
        assert_eq!(v["error"], codigo, "{cuerpo} → {v}");
    }
    // Campo desconocido en el cuerpo.
    let (s, _) = p
        .pedir(
            "PATCH",
            &ruta,
            APP,
            Some(json!({"valores": {"NOMBRE": "x"}, "otro": 1})),
        )
        .await;
    assert!(s.is_client_error());
    assert!(p.auditoria().is_empty());
}

#[tokio::test]
async fn permisos() {
    let p = preparar();
    let cuerpo = json!({"valores": {"NOMBRE": "Eva"}});
    let (s, v) = p
        .pedir(
            "PATCH",
            &format!("{BASE}/registros/2"),
            LECTOR,
            Some(cuerpo.clone()),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["error"], "sin_permiso_escritura");
    // Producción: el cliente la lee pero no puede escribir en ella.
    let (s, v) = p
        .pedir(
            "PATCH",
            "/fuentes/clinica/tablas/docs/registros/2",
            APP,
            Some(cuerpo),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["error"], "sin_permiso_escritura");
    let (s, _) = p
        .pedir("GET", &format!("{BASE}/escribible"), LECTOR, None)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn campos_ocultos_no_existen_al_escribir() {
    let p = preparar();
    let (s, v) = p
        .pedir(
            "PATCH",
            &format!("{BASE}/registros/2"),
            OCULTO,
            Some(json!({"valores": {"NOMBRE": "Eva"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(
        v["mensaje"],
        "búsqueda no válida: no existe el campo NOMBRE"
    );
    let (s, v) = p
        .pedir(
            "PATCH",
            &format!("{BASE}/registros/2"),
            OCULTO,
            Some(json!({"valores": {"IMPORTE": 1}, "si_coincide": {"NOMBRE": "ana"}})),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    let (s, v) = p
        .pedir(
            "POST",
            &format!("{BASE}/registros"),
            OCULTO,
            Some(json!({"valores": {"NUM_DOC": "0000003000"}})),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["valores"].get("NOMBRE").is_none());
    assert_eq!(v["valores"]["NUM_DOC"], "0000003000");
    // La auditoría guarda el registro entero.
    assert!(p.auditoria()[0]["valores"].get("NOMBRE").is_some());

    let (s, v) = p
        .pedir("GET", &format!("{BASE}/escribible"), OCULTO, None)
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["tabla"], "pruebas.docs");
    let libres: Vec<&str> = v["campos_libres"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(libres, ["NUM_DOC", "IMPORTE"]);
}

#[test]
fn configuracion_de_escritura() {
    // Sin auditoría.
    let e = error_config("", "");
    assert!(e.contains("auditoria"), "{e}");
    // Escribir en una fuente de lectura.
    let e = error_config(
        r#"auditoria = "a.jsonl""#,
        &format!(
            r#"
[[servidor.clientes]]
nombre = "malo"
token_sha256 = "{}"
fuentes = ["clinica"]
escribir = ["clinica"]
"#,
            sha256_hex("mdg_malo")
        ),
    );
    assert!(e.contains("la fuente es de lectura"), "{e}");
    // Escribir en una fuente que no lee.
    let e = error_config(
        r#"auditoria = "a.jsonl""#,
        &format!(
            r#"
[[servidor.clientes]]
nombre = "malo"
token_sha256 = "{}"
fuentes = ["clinica"]
escribir = ["pruebas"]
"#,
            sha256_hex("mdg_malo")
        ),
    );
    assert!(e.contains("lista fuentes"), "{e}");
}
