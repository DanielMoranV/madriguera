mod comun;

use comun::ConstructorDbf;
use madriguera::{Configuracion, Error, Valor};

fn preparar() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for sub in ["clinica", "laboratorio", "clinica_prueba"] {
        std::fs::create_dir(dir.path().join(sub)).unwrap();
    }
    // Mismo nombre de archivo en dos fuentes, contenido distinto.
    ConstructorDbf::vfp()
        .campo("ORIGEN", b'C', 12, 0)
        .registro(b' ', &[b"clinica"])
        .escribir(&dir.path().join("clinica"), "SC0021.DBF");
    ConstructorDbf::vfp()
        .campo("ORIGEN", b'C', 12, 0)
        .registro(b' ', &[b"laboratorio"])
        .escribir(&dir.path().join("laboratorio"), "sc0021.dbf");
    ConstructorDbf::vfp()
        .campo("X", b'C', 1, 0)
        .escribir(&dir.path().join("laboratorio"), "Sc0001.Dbf");
    dir
}

const CONFIG: &str = r#"
[fuentes.clinica]
ruta = "clinica"

[fuentes.laboratorio]
ruta = "laboratorio"
codepage = "cp1252"

[fuentes.clinica_prueba]
ruta = "clinica_prueba"
modo = "escritura"
prueba_de = "clinica"
"#;

#[test]
fn tablas_con_el_mismo_nombre_en_dos_fuentes() {
    let dir = preparar();
    let cfg = Configuracion::desde_toml(CONFIG, dir.path()).unwrap();
    let a = cfg.abrir("clinica.sc0021").unwrap();
    let b = cfg.abrir("laboratorio.SC0021").unwrap();
    assert_eq!(
        a.registro(1).unwrap().valor("ORIGEN"),
        Some(&Valor::Texto("clinica".into()))
    );
    assert_eq!(
        b.registro(1).unwrap().valor("ORIGEN"),
        Some(&Valor::Texto("laboratorio".into()))
    );
}

#[test]
fn listado_de_tablas() {
    let dir = preparar();
    let cfg = Configuracion::desde_toml(CONFIG, dir.path()).unwrap();
    assert_eq!(
        cfg.fuente("laboratorio").unwrap().tablas().unwrap(),
        ["Sc0001", "sc0021"]
    );
    assert!(cfg
        .fuente("clinica_prueba")
        .unwrap()
        .tablas()
        .unwrap()
        .is_empty());
    assert!(matches!(
        cfg.abrir("clinica.noexiste"),
        Err(Error::NoEncontrado { .. })
    ));
    assert!(matches!(
        cfg.abrir("sin_punto"),
        Err(Error::Configuracion(_))
    ));
    assert!(matches!(
        cfg.abrir("otra.sc0021"),
        Err(Error::Configuracion(_))
    ));
}

#[test]
fn escritura_solo_en_copias_de_prueba() {
    let dir = preparar();
    let cfg = r#"
[fuentes.clinica]
ruta = "clinica"
modo = "escritura"
"#;
    let e = Configuracion::desde_toml(cfg, dir.path()).unwrap_err();
    assert!(e.to_string().contains("prueba_de"), "{e}");
}

#[test]
fn prueba_y_produccion_no_pueden_ser_la_misma_carpeta() {
    let dir = preparar();
    let cfg = r#"
[fuentes.clinica]
ruta = "clinica"

[fuentes.clinica_prueba]
ruta = "./clinica/"
modo = "escritura"
prueba_de = "clinica"
"#;
    let e = Configuracion::desde_toml(cfg, dir.path()).unwrap_err();
    assert!(e.to_string().contains("misma carpeta"), "{e}");
}

#[test]
fn errores_de_configuracion() {
    let dir = preparar();
    let casos = [
        (
            "[fuentes.\"con espacio\"]\nruta = \"clinica\"",
            "nombre de fuente",
        ),
        (
            "[fuentes.a]\nruta = \"clinica\"\ncodepage = \"klingon\"",
            "codepage",
        ),
        (
            "[fuentes.a]\nruta = \"clinica\"\nprueba_de = \"b\"",
            "no existe",
        ),
        (
            "[fuentes.a]\nruta = \"clinica\"\ndesconocido = 1",
            "unknown field",
        ),
    ];
    for (texto, esperado) in casos {
        let e = Configuracion::desde_toml(texto, dir.path()).unwrap_err();
        assert!(e.to_string().contains(esperado), "{texto}: {e}");
    }
}
