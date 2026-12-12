//! Protocolo PostgreSQL y SQL sobre tablas sintéticas.
#![cfg(feature = "sql")]

#[path = "../../madriguera/tests/comun/mod.rs"]
mod comun;

use std::sync::Arc;

use comun::cdx::{ConstructorCdx, TagDef};
use comun::ConstructorDbf;
use datafusion::arrow::array::AsArray;
use datafusion::arrow::datatypes::UInt32Type;
use datafusion::prelude::SessionContext;
use madriguera::dbf::TABLA_CDX;
use madriguera::Configuracion;
use madriguera_servidor::config::{sha256_hex, SeccionServidor};
use madriguera_servidor::{sql, Estado};

const TOKEN: &str = "mdg_sql_prueba";
const TOKEN_AUD: &str = "mdg_sql_auditor";

/// 40 registros, documento repetido de 4 en 4, el 7 borrado. Al tag
/// NUM_DOC le falta a propósito la entrada del registro 5: una consulta
/// resuelta por el índice no lo devuelve, un recorrido sí.
fn tabla(dir: &std::path::Path) {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 10, 0)
        .campo("IMPORTE", b'N', 10, 2)
        .campo("NOMBRE", b'C', 12, 0);
    t.flags = TABLA_CDX;
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 10, b' ');
    for i in 0..40u32 {
        let d = format!("{:010}", 1000 + i / 4);
        t = t.registro(
            if i == 6 { b'*' } else { b' ' },
            &[
                d.as_bytes(),
                format!("{:>10.2}", i as f64 * 2.5).as_bytes(),
                ["ana", "Beatriz", "carlos", "Dora"][i as usize % 4].as_bytes(),
            ],
        );
        if i != 4 {
            doc = doc.entrada(d.as_bytes(), i + 1);
        }
    }
    t.escribir(dir, "DOCS.DBF");
    ConstructorCdx::nuevo(5).tag(doc).escribir(dir, "DOCS.CDX");
}

fn preparar(extra: &str) -> (tempfile::TempDir, Arc<Estado>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("clinica")).unwrap();
    std::fs::create_dir_all(dir.path().join("lab")).unwrap();
    tabla(&dir.path().join("clinica"));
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
fuentes = ["*"]
[[servidor.clientes]]
nombre = "auditor"
token_sha256 = "{}"
fuentes = ["clinica"]
[[servidor.clientes.restricciones]]
tabla = "clinica.docs"
ocultar = ["NOMBRE"]
"#,
        sha256_hex(TOKEN),
        sha256_hex(TOKEN_AUD)
    );
    let fuentes = Configuracion::desde_toml(&toml, dir.path()).unwrap();
    let servidor = SeccionServidor::desde_toml(&toml, dir.path(), &fuentes).unwrap();
    (dir, Estado::nuevo(fuentes, servidor))
}

fn contexto(estado: &Arc<Estado>, cliente: &str) -> SessionContext {
    let c = estado
        .servidor
        .clientes
        .iter()
        .find(|c| c.nombre == cliente)
        .unwrap()
        .clone();
    sql::sesion(estado, Arc::new(c)).unwrap()
}

async fn recnos(ctx: &SessionContext, consulta: &str) -> Vec<u32> {
    let lotes = ctx.sql(consulta).await.unwrap().collect().await.unwrap();
    lotes
        .iter()
        .flat_map(|l| {
            let c = l.column(0).as_primitive::<UInt32Type>().clone();
            (0..c.len()).map(move |i| c.value(i))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn consultas_y_borrados() {
    let (_dir, estado) = preparar("");
    let ctx = contexto(&estado, "laravel");
    // Sin el registro borrado (7).
    let todos = recnos(&ctx, "select _recno from clinica.docs order by _recno").await;
    assert_eq!(todos.len(), 39);
    assert!(!todos.contains(&7));
    // El esquema por omisión es la primera fuente.
    let r = recnos(
        &ctx,
        "select _recno from docs where nombre = 'Dora' order by 1",
    )
    .await;
    assert_eq!(r, [4, 8, 12, 16, 20, 24, 28, 32, 36, 40]);
    // Por número de registro: el 7 está borrado, el 99 no existe.
    let r = recnos(
        &ctx,
        "select _recno from clinica.docs where _recno in (5, 7, 99) order by 1",
    )
    .await;
    assert_eq!(r, [5]);
    assert_eq!(
        recnos(&ctx, "select _recno from clinica.docs where _recno = 40").await,
        [40]
    );
    let lotes = ctx
        .sql("select sum(importe), count(*) from clinica.docs where importe between 10 and 20")
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    let texto = datafusion::arrow::util::pretty::pretty_format_batches(&lotes)
        .unwrap()
        .to_string();
    // 10 + 12,5 + 17,5 + 20: el 15 es del registro 7, borrado.
    assert!(texto.contains("60.00") && texto.contains("| 4 "), "{texto}");
}

#[tokio::test(flavor = "multi_thread")]
async fn los_filtros_usan_el_indice() {
    let (_dir, estado) = preparar("");
    let ctx = contexto(&estado, "laravel");
    // Por el índice: falta el 5, que no está en el CDX.
    let por_indice = "select _recno from clinica.docs where num_doc = '0000001001' order by 1";
    assert_eq!(recnos(&ctx, por_indice).await, [6, 8]);
    let en =
        "select _recno from clinica.docs where num_doc in ('0000001001', '0000001002') order by 1";
    assert_eq!(recnos(&ctx, en).await, [6, 8, 9, 10, 11, 12]);
    let prefijo = "select _recno from clinica.docs where num_doc like '000000100%' order by 1";
    assert!(!recnos(&ctx, prefijo).await.contains(&5));
    let rango = "select _recno from clinica.docs where num_doc >= '0000001001' and num_doc < '0000001002' order by 1";
    assert_eq!(recnos(&ctx, rango).await, [6, 8]);
    // Sin índice (la expresión no es el campo): recorre y lo encuentra.
    let recorrido = "select _recno from clinica.docs where trim(num_doc) = '0000001001' order by 1";
    assert_eq!(recnos(&ctx, recorrido).await, [5, 6, 8]);
    // El índice reduce lo leído, pero el filtro se aplica igual: un
    // documento que existe con otro filtro encima.
    let mixto = "select _recno from clinica.docs where num_doc = '0000001001' and nombre = 'Dora'";
    assert_eq!(recnos(&ctx, mixto).await, [8]);
}

#[tokio::test(flavor = "multi_thread")]
async fn permisos() {
    let (_dir, estado) = preparar("");
    let ctx = contexto(&estado, "auditor");
    let e = ctx.sql("select nombre from docs").await.unwrap_err();
    assert!(e.to_string().contains("nombre"), "{e}");
    let lotes = ctx
        .sql("select * from docs limit 1")
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    let nombres: Vec<String> = lotes[0]
        .schema()
        .fields()
        .iter()
        .map(|f| f.name().clone())
        .collect();
    assert_eq!(nombres, ["_recno", "num_doc", "importe"]);
    // La fuente lab no existe para este cliente.
    assert!(ctx.sql("select * from lab.x").await.is_err());
    let esquemas = ctx
        .sql("select schema_name from information_schema.schemata where schema_name in ('clinica', 'lab')")
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    assert_eq!(esquemas.iter().map(|l| l.num_rows()).sum::<usize>(), 1);
}

fn puerto_libre() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test(flavor = "multi_thread")]
async fn protocolo_postgres() {
    let (_dir, estado) = preparar("");
    let puerto = puerto_libre();
    let direccion = format!("127.0.0.1:{puerto}").parse().unwrap();
    let tarea = tokio::spawn(sql::servir(Arc::clone(&estado), direccion, None));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let conectar = |usuario: &str, clave: &str| {
        let cadena = format!(
            "host=127.0.0.1 port={puerto} dbname=madriguera user={usuario} password={clave}"
        );
        async move { tokio_postgres::connect(&cadena, tokio_postgres::NoTls).await }
    };
    assert!(conectar("laravel", "mdg_otro").await.is_err());
    // El token de otro cliente no vale con este usuario.
    assert!(conectar("laravel", TOKEN_AUD).await.is_err());

    let (c, conexion) = conectar("laravel", TOKEN).await.unwrap();
    tokio::spawn(conexion);
    // Lo que hace PDO al conectar.
    c.batch_execute("SET NAMES 'utf8'; SET search_path TO public")
        .await
        .unwrap();
    // Lo que hacen SQLAlchemy y psycopg.
    c.batch_execute("SAVEPOINT a; RELEASE SAVEPOINT a")
        .await
        .unwrap();
    let v: String = c.query_one("select version()", &[]).await.unwrap().get(0);
    assert!(v.starts_with("PostgreSQL 16"), "{v}");
    // Protocolo extendido con parámetros.
    let filas = c
        .query(
            "select _recno, nombre from clinica.docs where num_doc = $1 order by _recno",
            &[&"0000001002"],
        )
        .await
        .unwrap();
    let r: Vec<(i64, String)> = filas
        .iter()
        .map(|f| (f.get::<_, i64>(0), f.get::<_, String>(1)))
        .collect();
    assert_eq!(
        r,
        [
            (9, "ana".into()),
            (10, "Beatriz".into()),
            (11, "carlos".into()),
            (12, "Dora".into())
        ]
    );
    for prohibida in [
        "copy (select 1) to '/tmp/madriguera_prueba.csv'",
        "create table t as select 1",
        "drop schema clinica",
        "set datafusion.execution.batch_size = 1",
    ] {
        let e = c.simple_query(prohibida).await.unwrap_err();
        assert!(
            e.as_db_error()
                .is_some_and(|d| d.message().contains("solo lectura")),
            "{prohibida}: {e:?}"
        );
    }
    // Sin permiso de escritura (las pruebas de escritura, en sql_escritura.rs).
    let e = c
        .simple_query("insert into clinica.docs (num_doc) values ('x')")
        .await
        .unwrap_err();
    assert!(
        e.as_db_error().is_some_and(|d| d.code().code() == "42501"),
        "{e:?}"
    );
    assert!(!std::path::Path::new("/tmp/madriguera_prueba.csv").exists());
    tarea.abort();
}
