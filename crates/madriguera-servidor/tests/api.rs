//! Pruebas de la API sobre tablas sintéticas, sin red.

#[path = "../../madriguera/tests/comun/mod.rs"]
mod comun;

use std::path::Path;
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

const TOKEN: &str = "mdg_prueba_clinica";
const TOKEN_LAB: &str = "mdg_prueba_lab";

/// 60 registros; documento repetido de 4 en 4; el 7 borrado.
fn tabla(dir: &Path) {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 10, 0)
        .campo("IMPORTE", b'N', 10, 2)
        .campo("NOMBRE", b'C', 12, 0);
    t.flags = TABLA_CDX;
    let nombres = ["ana", "Anabel", "beatriz", "Carlos"];
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 10, b' ');
    let mut imp = TagDef::nuevo("IMPORTE", "IMPORTE", 8, 0);
    let mut nom = TagDef::nuevo("NOMBRE", "UPPER(NOMBRE)", 12, b' ');
    for i in 0..60u32 {
        let d = format!("{:010}", 1000 + i / 4);
        let importe = (i as f64 - 20.0) * 1.5;
        let nombre = nombres[i as usize % 4];
        t = t.registro(
            if i == 6 { b'*' } else { b' ' },
            &[
                d.as_bytes(),
                format!("{importe:>10.2}").as_bytes(),
                nombre.as_bytes(),
            ],
        );
        doc = doc.entrada(d.as_bytes(), i + 1);
        imp = imp.entrada(&doble_ordenable(importe), i + 1);
        nom = nom.entrada(nombre.to_uppercase().as_bytes(), i + 1);
    }
    t.escribir(dir, "DOCS.DBF");
    ConstructorCdx::nuevo(5)
        .tag(doc)
        .tag(imp)
        .tag(nom)
        .escribir(dir, "DOCS.CDX");
}

struct Prueba {
    _dir: tempfile::TempDir,
    estado: Arc<Estado>,
}

fn preparar(extra: &str) -> Prueba {
    let dir = tempfile::tempdir().unwrap();
    let clinica = dir.path().join("clinica");
    let lab = dir.path().join("lab");
    std::fs::create_dir_all(&clinica).unwrap();
    std::fs::create_dir_all(&lab).unwrap();
    tabla(&clinica);
    let toml = format!(
        r#"
[fuentes.clinica]
ruta = "clinica"
[fuentes.lab]
ruta = "lab"

[servidor]
{extra}

[[servidor.clientes]]
nombre = "laravel"
token_sha256 = "{}"
fuentes = ["clinica"]

[[servidor.clientes]]
nombre = "laboratorio"
token_sha256 = "{}"
fuentes = ["lab"]
"#,
        sha256_hex(TOKEN),
        sha256_hex(TOKEN_LAB)
    );
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap();
    Prueba {
        estado: Estado::nuevo(fuentes, servidor),
        _dir: dir,
    }
}

impl Prueba {
    async fn pedir(
        &self,
        metodo: &str,
        ruta: &str,
        token: Option<&str>,
        cuerpo: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(metodo).uri(ruta);
        if let Some(t) = token {
            req = req.header("authorization", format!("Bearer {t}"));
        }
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
        let valor = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (estado, valor)
    }

    async fn get(&self, ruta: &str) -> (StatusCode, Value) {
        self.pedir("GET", ruta, Some(TOKEN), None).await
    }
}

fn recnos(v: &Value) -> Vec<u64> {
    v["registros"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["_recno"].as_u64().unwrap())
        .collect()
}

const T: &str = "/fuentes/clinica/tablas/docs";

#[tokio::test]
async fn autenticacion_y_permisos() {
    let p = preparar("");
    let (e, v) = p.pedir("GET", "/salud", None, None).await;
    assert_eq!((e, v["estado"].as_str()), (StatusCode::OK, Some("ok")));

    let (e, v) = p.pedir("GET", "/fuentes", None, None).await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("no_autenticado"))
    );
    let (e, _) = p.pedir("GET", "/fuentes", Some("mdg_otro"), None).await;
    assert_eq!(e, StatusCode::UNAUTHORIZED);

    let (e, v) = p.get("/fuentes").await;
    assert_eq!(e, StatusCode::OK);
    assert_eq!(
        v["fuentes"],
        json!([{"nombre": "clinica", "modo": "lectura", "prueba_de": null}])
    );

    let (e, v) = p.pedir("GET", T, Some(TOKEN_LAB), None).await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::FORBIDDEN, Some("sin_permiso"))
    );
    let (e, v) = p.get("/fuentes/otra/tablas").await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("fuente_inexistente"))
    );
    let (e, v) = p.get("/nada").await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("ruta_inexistente"))
    );
}

#[tokio::test]
async fn tablas_e_informacion() {
    let p = preparar("");
    let (e, v) = p.get("/fuentes/clinica/tablas").await;
    assert_eq!(e, StatusCode::OK);
    assert_eq!(v["tablas"], json!(["DOCS"]));

    // Sin distinguir mayúsculas, como en FoxPro.
    let (e, v) = p.get("/fuentes/clinica/tablas/Docs").await;
    assert_eq!(e, StatusCode::OK, "{v}");
    assert_eq!(v["registros"], 60);
    assert_eq!(v["campos"][0]["nombre"], "NUM_DOC");
    assert_eq!(v["diagnostico"]["consistente"], true);
    let tags: Vec<&str> = v["indices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["nombre"].as_str().unwrap())
        .collect();
    assert_eq!(tags, ["IMPORTE", "NOMBRE", "NUM_DOC"]);
    // No se exponen rutas del servidor.
    assert!(!v.to_string().contains("clinica/"));

    let (e, v) = p.get("/fuentes/clinica/tablas/noexiste").await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("no_encontrado"))
    );
    let (e, _) = p
        .get("/fuentes/clinica/tablas/..%2F..%2Fetc%2Fpasswd")
        .await;
    assert_eq!(e, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn registros_paginados() {
    let p = preparar("");
    let (e, v) = p
        .get(&format!("{T}/registros?limite=25&campos=importe"))
        .await;
    assert_eq!(e, StatusCode::OK, "{v}");
    assert_eq!(v["siguiente"], 26);
    assert_eq!(v["total_tabla"], 60);
    assert_eq!(
        v["registros"][0],
        json!({"_recno": 1, "_deleted": false, "IMPORTE": "-30"})
    );

    let (_, v) = p.get(&format!("{T}/registros?desde=51&limite=25")).await;
    assert_eq!(recnos(&v), (51..=60).collect::<Vec<_>>());
    assert_eq!(v["siguiente"], Value::Null);

    let (_, v) = p
        .get(&format!("{T}/registros?limite=8&sin_borrados=true"))
        .await;
    assert_eq!(recnos(&v), [1, 2, 3, 4, 5, 6, 8, 9]);
    // Como lo envía PHP con http_build_query.
    let (_, v) = p
        .get(&format!("{T}/registros?limite=8&sin_borrados=1"))
        .await;
    assert_eq!(recnos(&v), [1, 2, 3, 4, 5, 6, 8, 9]);
    let (e, _) = p.get(&format!("{T}/registros?sin_borrados=quizas")).await;
    assert_eq!(e, StatusCode::BAD_REQUEST);

    let (e, v) = p.get(&format!("{T}/registros/7")).await;
    assert_eq!(e, StatusCode::OK);
    assert_eq!(
        (v["_deleted"].as_bool(), v["NOMBRE"].as_str()),
        (Some(true), Some("beatriz"))
    );
    let (e, v) = p.get(&format!("{T}/registros/61")).await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("registro_inexistente"))
    );

    for malo in ["limite=0", "limite=10001", "campos=NOEXISTE", "otro=1"] {
        let (e, _) = p.get(&format!("{T}/registros?{malo}")).await;
        assert_eq!(e, StatusCode::BAD_REQUEST, "{malo}");
    }
}

#[tokio::test]
async fn busquedas() {
    let p = preparar("");
    let (e, v) = p
        .get(&format!("{T}/buscar?campo=num_doc&valor=0000001003"))
        .await;
    assert_eq!(e, StatusCode::OK, "{v}");
    assert_eq!(
        (v["via"].as_str(), v["tag"].as_str()),
        (Some("indice"), Some("NUM_DOC"))
    );
    assert_eq!(recnos(&v), [13, 14, 15, 16]);
    assert_eq!(
        (v["total"].as_u64(), v["truncado"].as_bool()),
        (Some(4), Some(false))
    );

    let (_, v) = p
        .get(&format!(
            "{T}/buscar?campo=NUM_DOC&valor=0000001001&sin_borrados=true&modo=verificar"
        ))
        .await;
    assert_eq!(recnos(&v), [5, 6, 8]);
    assert_eq!(v["via"], "verificada");

    let (_, v) = p
        .get(&format!(
            "{T}/buscar?campo=IMPORTE&desde=-3&hasta=3&campos=IMPORTE"
        ))
        .await;
    assert_eq!(recnos(&v), [19, 20, 21, 22, 23]);
    let (_, v) = p.get(&format!("{T}/buscar?campo=IMPORTE&hasta=-27")).await;
    assert_eq!(recnos(&v), [1, 2, 3]);

    let (_, v) = p
        .get(&format!("{T}/buscar?tag=nombre&prefijo=AN&limite=5"))
        .await;
    assert_eq!(
        (v["total"].as_u64(), v["truncado"].as_bool()),
        (Some(30), Some(true))
    );
    assert_eq!(v["registros"].as_array().unwrap().len(), 5);

    // Un campo sin tag: recorre la tabla y lo dice.
    let (_, v) = p
        .get(&format!("{T}/buscar?campo=NOMBRE&valor=Carlos"))
        .await;
    assert_eq!(v["via"], "recorrido");
    assert_eq!(v["total"], 15);
    assert!(v["motivo"].as_str().unwrap().contains("ningún tag"));

    for (malo, codigo) in [
        ("campo=IMPORTE&valor=abc", "busqueda_invalida"),
        ("campo=NOEXISTE&valor=1", "busqueda_invalida"),
        ("campo=NUM_DOC", "peticion_invalida"),
        ("campo=NUM_DOC&tag=NUM_DOC&valor=1", "peticion_invalida"),
        ("campo=NUM_DOC&valor=1&prefijo=1", "peticion_invalida"),
        ("campo=NUM_DOC&valor=1&modo=rapido", "peticion_invalida"),
    ] {
        let (e, v) = p.get(&format!("{T}/buscar?{malo}")).await;
        assert_eq!(
            (e, v["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some(codigo)),
            "{malo}"
        );
    }
}

#[tokio::test]
async fn busqueda_de_varios_valores() {
    let p = preparar("max_valores = 3");
    let ruta = format!("{T}/buscar");
    let cuerpo = json!({
        "campo": "NUM_DOC",
        "valores": ["0000001000", "0000009999", "0000001014"],
        "campos": ["NUM_DOC"],
        "sin_borrados": true,
    });
    let (e, v) = p.pedir("POST", &ruta, Some(TOKEN), Some(cuerpo)).await;
    assert_eq!(e, StatusCode::OK, "{v}");
    let r = v["resultados"].as_array().unwrap();
    assert_eq!(r.len(), 3);
    assert_eq!(r[0]["valor"], "0000001000");
    assert_eq!(recnos(&r[0]), [1, 2, 3, 4]);
    assert_eq!(recnos(&r[1]), Vec::<u64>::new());
    assert_eq!(recnos(&r[2]), [57, 58, 59, 60]);
    assert_eq!(
        r[2]["registros"][0],
        json!({"_recno": 57, "_deleted": false, "NUM_DOC": "0000001014"})
    );

    let numeros = json!({"campo": "IMPORTE", "valores": [-30, "1.5"]});
    let (_, v) = p.pedir("POST", &ruta, Some(TOKEN), Some(numeros)).await;
    assert_eq!(recnos(&v["resultados"][0]), [1]);
    assert_eq!(recnos(&v["resultados"][1]), [22]);

    let muchos = json!({"campo": "NUM_DOC", "valores": ["1", "2", "3", "4"]});
    let (e, _) = p.pedir("POST", &ruta, Some(TOKEN), Some(muchos)).await;
    assert_eq!(e, StatusCode::BAD_REQUEST);
    // Un documento como número se rechaza: perdería los ceros a la izquierda.
    let numero = json!({"campo": "NUM_DOC", "valores": [1000]});
    let (e, v) = p.pedir("POST", &ruta, Some(TOKEN), Some(numero)).await;
    assert_eq!(e, StatusCode::BAD_REQUEST);
    assert!(v["mensaje"].as_str().unwrap().contains("como texto"));
}

#[tokio::test]
async fn indices_y_validacion() {
    let p = preparar("");
    let (_, v) = p.get(&format!("{T}/indices")).await;
    assert_eq!(v["indices"][1]["expresion"], "UPPER(NOMBRE)");
    let (e, v) = p.get(&format!("{T}/validar")).await;
    assert_eq!(e, StatusCode::OK, "{v}");
    let informes = v["informes"].as_array().unwrap();
    assert_eq!(informes.len(), 3);
    assert!(informes
        .iter()
        .all(|i| i["correcto"] == true && i["entradas"] == 60));
    let (e, v) = p.get(&format!("{T}/validar?tag=otro")).await;
    assert_eq!(
        (e, v["error"].as_str()),
        (StatusCode::NOT_FOUND, Some("tag_inexistente"))
    );
}

#[tokio::test]
async fn cache_cambios_y_cierre() {
    let p = preparar("cerrar_inactivas_segundos = 0");
    let (_, v) = p.get(T).await;
    assert_eq!(v["registros"], 60);
    assert_eq!(p.estado.abiertas(), 1);

    // FoxPro añade un registro: la siguiente consulta lo ve.
    let ruta = p._dir.path().join("clinica").join("DOCS.DBF");
    let mut bytes = std::fs::read(&ruta).unwrap();
    let largo_reg = 1 + 10 + 10 + 12;
    let fin = bytes.len() - 1;
    let ultimo = bytes[fin - largo_reg..fin].to_vec();
    bytes.truncate(fin);
    bytes.extend_from_slice(&ultimo);
    bytes.push(0x1A);
    std::fs::write(&ruta, bytes).unwrap();
    let (_, v) = p.get(T).await;
    assert_eq!(v["registros"], 61);

    // Sin uso, se cierra.
    assert_eq!(p.estado.cerrar_inactivas(), 1);
    assert_eq!(p.estado.abiertas(), 0);
    let (_, v) = p.get(T).await;
    assert_eq!(v["registros"], 61);
}

#[tokio::test]
async fn sin_autenticacion_solo_en_local() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("c")).unwrap();
    tabla(&dir.path().join("c"));
    let toml = "[fuentes.c]\nruta = \"c\"\n[servidor]\nsin_autenticacion = true\n";
    let fuentes = Configuracion::desde_toml(toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(toml, dir.path(), &fuentes).unwrap();
    let estado = Estado::nuevo(fuentes, servidor);
    let r = app(estado)
        .oneshot(
            Request::get("/fuentes/c/tablas/docs")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}
