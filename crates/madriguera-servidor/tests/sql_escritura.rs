//! Escritura por el protocolo PostgreSQL sobre una fuente de pruebas
//! sintética.
#![cfg(feature = "sql")]

#[path = "../../madriguera/tests/comun/mod.rs"]
mod comun;

use std::path::Path;

use comun::cdx::{ConstructorCdx, TagDef};
use comun::ConstructorDbf;
use madriguera::cdx::clave::doble_ordenable;
use madriguera::dbf::TABLA_CDX;
use madriguera::{Configuracion, Tabla};
use madriguera_servidor::config::{sha256_hex, SeccionServidor};
use madriguera_servidor::{sql, Estado};
use tokio_postgres::{Client, SimpleQueryMessage};

const APP: &str = "mdg_sqlw_app";
const LECTOR: &str = "mdg_sqlw_lector";
const OCULTO: &str = "mdg_sqlw_oculto";

/// 6 registros con índice en NUM_DOC e IMPORTE; el 3 borrado.
fn tabla(dir: &Path) {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 10, 0)
        .campo("IMPORTE", b'N', 10, 2)
        .campo("NOMBRE", b'C', 12, 0);
    t.flags = TABLA_CDX;
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 10, b' ');
    let mut imp = TagDef::nuevo("IMPORTE", "IMPORTE", 8, 0);
    for i in 1..=6u32 {
        let d = format!("{:010}", 1000 + i);
        let importe = f64::from(i) * 2.5;
        t = t.registro(
            if i == 3 { b'*' } else { b' ' },
            &[d.as_bytes(), format!("{importe:>10.2}").as_bytes(), b"ana"],
        );
        doc = doc.entrada(d.as_bytes(), i);
        imp = imp.entrada(&doble_ordenable(importe), i);
    }
    t.escribir(dir, "DOCS.DBF");
    ConstructorCdx::nuevo(5)
        .tag(doc)
        .tag(imp)
        .escribir(dir, "DOCS.CDX");
}

struct Prueba {
    dir: tempfile::TempDir,
    tarea: tokio::task::JoinHandle<Result<(), String>>,
    puerto: u16,
}

impl Drop for Prueba {
    fn drop(&mut self) {
        self.tarea.abort();
    }
}

async fn preparar() -> Prueba {
    let dir = tempfile::tempdir().unwrap();
    for f in ["clinica", "pruebas"] {
        std::fs::create_dir_all(dir.path().join(f)).unwrap();
        tabla(&dir.path().join(f));
    }
    let toml = format!(
        r#"
[fuentes.clinica]
ruta = "clinica"
[fuentes.pruebas]
ruta = "pruebas"
modo = "escritura"
prueba_de = "clinica"

[servidor]
auditoria = "auditoria.jsonl"
max_registros = 4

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
"#,
        sha256_hex(APP),
        sha256_hex(LECTOR),
        sha256_hex(OCULTO)
    );
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap();
    let estado = Estado::nuevo(fuentes, servidor);
    let puerto = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let direccion = format!("127.0.0.1:{puerto}").parse().unwrap();
    let tarea = tokio::spawn(sql::servir(estado, direccion, None));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    Prueba { dir, tarea, puerto }
}

impl Prueba {
    async fn conectar(&self, usuario: &str, token: &str) -> Client {
        let cadena = format!(
            "host=127.0.0.1 port={} dbname=madriguera user={usuario} password={token}",
            self.puerto
        );
        let (c, conexion) = tokio_postgres::connect(&cadena, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(conexion);
        c
    }

    fn ruta(&self) -> std::path::PathBuf {
        self.dir.path().join("pruebas").join("DOCS.DBF")
    }

    /// Recnos vivos, leyendo el archivo.
    fn vivos(&self) -> Vec<u32> {
        let t = Tabla::abrir(self.ruta()).unwrap();
        (1..=t.len())
            .filter(|&n| !t.registro(n).unwrap().borrado)
            .collect()
    }

    fn indice_correcto(&self) -> bool {
        let t = Tabla::abrir(self.ruta()).unwrap();
        let i = t.indice().unwrap().unwrap();
        i.tags()
            .iter()
            .all(|tag| i.validar(&t, tag, 5).unwrap().correcto())
    }

    fn auditoria(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.dir.path().join("auditoria.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// Filas afectadas según la etiqueta de un `simple_query`.
async fn afectadas(c: &Client, sql: &str) -> u64 {
    let m = c.simple_query(sql).await.unwrap();
    m.iter()
        .find_map(|x| match x {
            SimpleQueryMessage::CommandComplete(n) => Some(*n),
            _ => None,
        })
        .unwrap()
}

fn codigo(e: &tokio_postgres::Error) -> String {
    e.as_db_error()
        .map(|d| format!("{} {}", d.code().code(), d.message()))
        .unwrap_or_else(|| format!("{e:?}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn altas_cambios_y_bajas() {
    let p = preparar().await;
    let c = p.conectar("app", APP).await;

    // Alta simple y de varias filas.
    let n = afectadas(
        &c,
        "insert into pruebas.docs (num_doc, importe, nombre) values ('0000002000', 1.5, 'luis')",
    )
    .await;
    assert_eq!(n, 1);
    let n = afectadas(
        &c,
        "insert into pruebas.docs values ('0000002001', 2, 'eva'), ('0000002002', 3, 'pio')",
    )
    .await;
    assert_eq!(n, 2);
    assert_eq!(p.vivos(), [1, 2, 4, 5, 6, 7, 8, 9]);

    // Cambio con expresión y filtro por el índice.
    let n = afectadas(
        &c,
        "update pruebas.docs set importe = importe + 1, num_doc = '0000003000' \
         where num_doc = '0000002001'",
    )
    .await;
    assert_eq!(n, 1);
    let r = c
        .query_one(
            "select _recno, cast(importe as varchar) from pruebas.docs where num_doc = '0000003000'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(r.get::<_, i64>(0), 8);
    assert_eq!(r.get::<_, String>(1), "3.00");
    // Sin cambios reales cuenta igual (como PostgreSQL), sin escribir.
    let n = afectadas(
        &c,
        "update pruebas.docs set nombre = 'ana' where _recno = 1",
    )
    .await;
    assert_eq!(n, 1);

    // Bajas por `_recno`.
    let n = afectadas(&c, "delete from pruebas.docs where _recno in (2, 4, 99)").await;
    assert_eq!(n, 2);
    assert_eq!(p.vivos(), [1, 5, 6, 7, 8, 9]);
    // Lo ya borrado no se cuenta.
    assert_eq!(
        afectadas(&c, "delete from pruebas.docs where _recno = 3").await,
        0
    );
    assert!(p.indice_correcto());

    let a = p.auditoria();
    assert_eq!(a.len(), 6, "{a:?}");
    assert!(a.iter().all(|l| l["cliente"] == "app"));
    assert!(a[0]["sql"].as_str().unwrap().starts_with("INSERT INTO"));
    assert_eq!(a[3]["operacion"], "cambiar");
    assert_eq!(a[5]["operacion"], "borrar");
}

#[tokio::test(flavor = "multi_thread")]
async fn sentencias_preparadas_y_returning() {
    let p = preparar().await;
    let c = p.conectar("app", APP).await;

    // Como Laravel: parámetros y `returning`.
    let filas = c
        .query(
            "insert into pruebas.docs (num_doc, nombre) values ($1, $2) returning _recno, nombre",
            &[&"0000002000", &"luis"],
        )
        .await
        .unwrap();
    assert_eq!(filas.len(), 1);
    assert_eq!(filas[0].get::<_, i64>(0), 7);
    assert_eq!(filas[0].get::<_, String>(1), "luis");

    let n = c
        .execute(
            "update pruebas.docs set nombre = $1 where _recno = $2",
            &[&"pepe", &7i64],
        )
        .await
        .unwrap();
    assert_eq!(n, 1);
    let filas = c
        .query(
            "update pruebas.docs set nombre = upper(nombre) where num_doc = $1 returning *",
            &[&"0000002000"],
        )
        .await
        .unwrap();
    assert_eq!(filas[0].get::<_, String>("nombre"), "PEPE");

    // DELETE … RETURNING devuelve lo que había.
    let filas = c
        .query(
            "delete from pruebas.docs where _recno = $1 returning num_doc",
            &[&7i64],
        )
        .await
        .unwrap();
    assert_eq!(filas[0].get::<_, String>(0), "0000002000");
    assert_eq!(p.vivos(), [1, 2, 4, 5, 6]);
    // Sin filas.
    let filas = c
        .query(
            "delete from pruebas.docs where _recno = $1 returning num_doc",
            &[&7i64],
        )
        .await
        .unwrap();
    assert!(filas.is_empty());
    assert!(p.indice_correcto());
}

#[tokio::test(flavor = "multi_thread")]
async fn permisos_y_errores() {
    let p = preparar().await;
    let app = p.conectar("app", APP).await;
    let lector = p.conectar("lector", LECTOR).await;
    let oculto = p.conectar("oculto", OCULTO).await;
    let alta = "insert into pruebas.docs (num_doc) values ('x')";

    let e = lector.simple_query(alta).await.unwrap_err();
    assert!(codigo(&e).starts_with("42501"), "{}", codigo(&e));
    // Fuente de producción.
    let e = app
        .simple_query("insert into clinica.docs (num_doc) values ('x')")
        .await
        .unwrap_err();
    assert!(codigo(&e).starts_with("42501"), "{}", codigo(&e));
    // Campo oculto: no existe.
    let e = oculto
        .simple_query("update pruebas.docs set nombre = 'x' where _recno = 1")
        .await
        .unwrap_err();
    assert!(codigo(&e).starts_with("42703"), "{}", codigo(&e));
    // Sin lista de columnas, solo las visibles: dos valores.
    assert_eq!(
        afectadas(&oculto, "insert into pruebas.docs values ('0000002000', 4)").await,
        1
    );
    for (sql, esperado) in [
        ("update pruebas.docs set _recno = 1", "428C9"),
        ("update pruebas.docs set no_existe = 1", "42703"),
        (
            "insert into pruebas.docs (num_doc) values ('a') on conflict do nothing",
            "0A000",
        ),
        (
            "insert into pruebas.docs (num_doc) values ('a', 'b')",
            "42601",
        ),
        // Más filas que `max_registros` (4).
        ("update pruebas.docs set nombre = 'x'", "54000"),
    ] {
        let e = app.simple_query(sql).await.unwrap_err();
        assert!(codigo(&e).starts_with(esperado), "{sql}: {}", codigo(&e));
    }

    // Un valor que no vale en la tercera fila: no se escribe ninguna.
    let antes = p.vivos();
    let e = app
        .simple_query(
            "insert into pruebas.docs (num_doc, importe) values \
             ('0000002001', '1'), ('0000002002', '2'), ('0000002003', 'abc')",
        )
        .await
        .unwrap_err();
    assert!(
        codigo(&e).starts_with("22023") && codigo(&e).contains("fila 3"),
        "{}",
        codigo(&e)
    );
    assert_eq!(p.vivos(), antes);
    assert!(p.indice_correcto());
}

#[tokio::test(flavor = "multi_thread")]
async fn transacciones() {
    let p = preparar().await;
    let c = p.conectar("app", APP).await;
    let alta = "insert into pruebas.docs (num_doc) values ('0000002000')";

    c.batch_execute("begin").await.unwrap();
    c.batch_execute(alta).await.unwrap();
    c.batch_execute("commit").await.unwrap();
    assert_eq!(p.vivos().len(), 6);

    // Leer y deshacer: nada que deshacer.
    c.batch_execute("begin; select 1; rollback").await.unwrap();

    // Escribir y deshacer: error, y la transacción queda abortada.
    c.batch_execute("begin").await.unwrap();
    c.batch_execute(alta).await.unwrap();
    let e = c.batch_execute("rollback").await.unwrap_err();
    assert!(codigo(&e).starts_with("25P02"), "{}", codigo(&e));
    assert!(codigo(&e).contains("1 filas"), "{}", codigo(&e));
    assert!(c.batch_execute("select 1").await.is_err());
    c.batch_execute("rollback").await.unwrap();
    c.batch_execute("select 1").await.unwrap();
    assert_eq!(p.vivos().len(), 7);

    // Puntos de guardado (DB::transaction anidado de Laravel).
    c.batch_execute("begin; savepoint a; select 1; rollback to savepoint a")
        .await
        .unwrap();
    c.batch_execute("savepoint b").await.unwrap();
    c.batch_execute(alta).await.unwrap();
    let e = c
        .batch_execute("rollback to savepoint b")
        .await
        .unwrap_err();
    assert!(codigo(&e).starts_with("25P02"), "{}", codigo(&e));
    c.batch_execute("rollback").await.unwrap();

    // Fuera de una transacción, nada cuenta.
    c.batch_execute(alta).await.unwrap();
    c.batch_execute("rollback").await.unwrap();
}
