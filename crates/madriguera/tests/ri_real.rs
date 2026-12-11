//! Reconocimiento del código RI de un DBC real, fuera del repositorio:
//! `MADRIGUERA_RI_DBC=/ruta/data.dbc cargo test --test ri_real -- --ignored --nocapture`.

use madriguera::{ri, Dbc};

#[test]
#[ignore]
fn reconocer_ri_de_un_dbc() {
    let ruta = std::env::var("MADRIGUERA_RI_DBC").expect("MADRIGUERA_RI_DBC");
    let dbc = Dbc::abrir(&ruta).unwrap();
    let codigo = dbc
        .procedimientos()
        .expect("el DBC no tiene procedimientos");
    let ri = ri::analizar(codigo).unwrap();
    for t in dbc
        .objetos()
        .iter()
        .filter(|o| o.tipo.eq_ignore_ascii_case("Table"))
    {
        for (que, tr) in [
            ("borrar", ri.borrar(&t.nombre)),
            ("actualizar", ri.actualizar(&t.nombre)),
        ] {
            if let Some(tr) = tr {
                println!("{} {que}: {tr:?}", t.nombre);
                assert!(tr.is_ok(), "{} {que}", t.nombre);
            }
        }
    }
}

/// Código RI para el experimento `docs/vfp/8_ri.prg`: DBC `RID`, padre `p`
/// con hijas `h1` y `h2` por `NUM` (tag `num`).
/// `MADRIGUERA_VOLCADO=<carpeta> cargo test --test ri_real volcar -- --ignored`.
#[test]
#[ignore]
fn volcar_ri_del_experimento() {
    let dir = std::path::PathBuf::from(std::env::var("MADRIGUERA_VOLCADO").unwrap());
    let cascada = |hija: &str, tag: Option<&str>| ri::Cascada {
        hija: hija.into(),
        tag_hija: tag.map(Into::into),
        expr_padre: "NUM".into(),
        expr_hija: "NUM".into(),
    };
    let codigo = ri::generar(
        "RID",
        &[ri::TriggersTabla {
            tabla: "p".into(),
            borrar: Some(vec![cascada("h1", Some("num")), cascada("h2", Some("num"))]),
            actualizar: Some(vec![cascada("h1", None), cascada("h2", None)]),
        }],
    );
    assert!(ri::analizar(&codigo).unwrap().borrar("p").unwrap().is_ok());
    std::fs::write(dir.join("ri_codigo.prg"), codigo).unwrap();
}
