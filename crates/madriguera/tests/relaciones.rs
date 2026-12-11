//! Relaciones del DBC, del código RI y declaradas, con datos sintéticos.

mod comun;

use std::path::Path;

use comun::cdx::{ConstructorCdx, TagDef};
use comun::dbc::ConstructorDbc;
use comun::ConstructorDbf;
use madriguera::dbf::TABLA_CDX;
use madriguera::relaciones::Origen;
use madriguera::ri::{generar, Cascada, TriggersTabla};
use madriguera::{Configuracion, Direccion, Error, Via};

const CONFIG: &str = r#"
[fuentes.clin]
ruta = "clin"

[fuentes.clin_prueba]
ruta = "clin_prueba"
modo = "escritura"
prueba_de = "clin"

[fuentes.lab]
ruta = "lab"

[fuentes.lab_prueba]
ruta = "lab_prueba"
modo = "escritura"
prueba_de = "lab"

[[relacion]]
nombre = "orden_guias"
padre = "lab.ordenes.NUM_ORD"
hija = "clin.guias.num_lab"

[[relacion]]
nombre = "orden_guias_expr"
padre = "lab.ordenes.NUM_ORD"
hija = 'clin.guias.PADL(ALLTRIM(NUM_LAB),4,"0")'
"#;

struct Entorno {
    _dir: tempfile::TempDir,
    cfg: Configuracion,
}

/// Tabla de una columna de texto, con un tag opcional sobre ella.
fn tabla_simple(dir: &Path, nombre: &str, campo: &'static str, largo: u8, filas: &[(&str, bool)]) {
    let mut t = ConstructorDbf::vfp().campo(campo, b'C', largo, 0);
    for (v, borrado) in filas {
        t = t.registro(if *borrado { b'*' } else { b' ' }, &[v.as_bytes()]);
    }
    t.escribir(dir, &format!("{nombre}.dbf"));
}

fn con_tag(
    dir: &Path,
    nombre: &str,
    tag: &str,
    expr: &str,
    largo: usize,
    entradas: &[(&str, u32)],
) {
    let mut ordenadas = entradas.to_vec();
    ordenadas.sort();
    let mut t = TagDef::nuevo(tag, expr, largo, b' ');
    for (k, r) in ordenadas {
        t = t.entrada(k.as_bytes(), r);
    }
    ConstructorCdx::nuevo(5)
        .tag(t)
        .escribir(dir, &format!("{nombre}.cdx"));
}

/// Carpeta de la clínica: DBC con doc → det (relación del DBC, tag
/// compuesto en la hija) y doc → lin (solo en el código RI, sin índice en
/// la hija); `guias` es libre. `marca` distingue la copia de pruebas.
fn clinica(dir: &Path) {
    // doc: D1, D2, D3 (borrado).
    let mut t = ConstructorDbf::vfp().campo("NUM_DOC", b'C', 6, 0);
    for (v, b) in [("D1", b' '), ("D2", b' '), ("D3", b'*')] {
        t = t.registro(b, &[v.as_bytes()]);
    }
    t.flags = TABLA_CDX;
    t.escribir(dir, "doc.dbf");
    con_tag(
        dir,
        "doc",
        "NUM_DOC",
        "NUM_DOC",
        6,
        &[("D1", 1), ("D2", 2), ("D3", 3)],
    );

    // det: (D1,A) (D1,B) (D2,A) (D9,A) huérfano, (D1,C) borrado.
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 6, 0)
        .campo("COD", b'C', 3, 0);
    let filas = [
        ("D1", "A", b' '),
        ("D1", "B", b' '),
        ("D2", "A", b' '),
        ("D9", "A", b' '),
        ("D1", "C", b'*'),
    ];
    for (d, c, b) in filas {
        t = t.registro(b, &[d.as_bytes(), c.as_bytes()]);
    }
    t.flags = TABLA_CDX;
    t.escribir(dir, "det.dbf");
    let claves: Vec<(String, u32)> = filas
        .iter()
        .enumerate()
        .map(|(i, (d, c, _))| (format!("{d:<6}{c:<3}"), i as u32 + 1))
        .collect();
    let claves: Vec<(&str, u32)> = claves.iter().map(|(k, r)| (k.as_str(), *r)).collect();
    con_tag(dir, "det", "NUMDOC", "NUM_DOC+COD", 9, &claves);

    // lin: más ancha que doc y sin índice: D1, D2, en blanco, D1.
    tabla_simple(
        dir,
        "lin",
        "NUM_DOC",
        8,
        &[("D1", false), ("D2", false), ("", false), ("D1", false)],
    );

    // guias: libre, con la orden del laboratorio.
    tabla_simple(
        dir,
        "guias",
        "NUM_LAB",
        10,
        &[("L1", false), ("L2", false), ("L7", false)],
    );

    let cascada = |hija: &str, tag: &str| Cascada {
        hija: hija.into(),
        tag_hija: Some(tag.into()),
        expr_padre: "NUM_DOC".into(),
        expr_hija: "NUM_DOC".into(),
    };
    let codigo = generar(
        "DATOS",
        &[TriggersTabla {
            tabla: "doc".into(),
            borrar: Some(vec![cascada("det", "numdoc"), cascada("lin", "num_doc")]),
            actualizar: None,
        }],
    );
    ConstructorDbc::nuevo()
        .codigo(&codigo)
        .tabla("doc", &[])
        .tabla("det", &[])
        .tabla("lin", &[])
        .relacion("det", "numdoc", "doc", "num_doc", "CCI", false)
        .relacion("lin", "num_doc", "doc", "num_doc", "", true)
        .escribir(dir, "datos");
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for c in ["clin", "clin_prueba", "lab", "lab_prueba"] {
            std::fs::create_dir(dir.path().join(c)).unwrap();
        }
        clinica(&dir.path().join("clin"));
        clinica(&dir.path().join("clin_prueba"));
        tabla_simple(
            &dir.path().join("lab"),
            "ordenes",
            "NUM_ORD",
            8,
            &[("L1", false), ("L2", false)],
        );
        // En la copia, L1 está en el registro 2.
        tabla_simple(
            &dir.path().join("lab_prueba"),
            "ordenes",
            "NUM_ORD",
            8,
            &[("L2", false), ("L1", false)],
        );
        let cfg = Configuracion::desde_toml(CONFIG, dir.path()).unwrap();
        Self { _dir: dir, cfg }
    }
}

fn recnos(g: &madriguera::relaciones::Relacionados) -> Vec<u32> {
    g.busqueda.registros.iter().map(|r| r.numero).collect()
}

#[test]
fn relaciones_de_los_tres_origenes() {
    let e = Entorno::nuevo();
    let rels = e.cfg.relaciones("clin").unwrap();
    let nombres: Vec<(&str, &str)> = rels
        .iter()
        .map(|r| (r.nombre.as_str(), r.origen.nombre()))
        .collect();
    // La relación borrada no cuenta; doc → det del código RI es la del DBC.
    assert_eq!(
        nombres,
        [
            ("doc_det", "dbc"),
            ("doc_lin", "ri"),
            ("orden_guias", "declarada"),
            ("orden_guias_expr", "declarada")
        ]
    );
    let det = &rels[0];
    assert_eq!(
        det.origen,
        Origen::Dbc {
            riinfo: "CCI".into()
        }
    );
    assert_eq!(det.padre.clave, "NUM_DOC");
    assert_eq!(det.hija.clave, "NUM_DOC+COD");
    assert_eq!(det.hija.tag.as_deref(), Some("numdoc"));
    assert_eq!(rels[2].padre.fuente, "lab");

    let lab = e.cfg.relaciones("lab").unwrap();
    assert_eq!(lab.len(), 2);
    assert_eq!(e.cfg.relaciones_de("clin.lin").unwrap().len(), 1);
    assert_eq!(e.cfg.relaciones_de("clin.GUIAS").unwrap().len(), 2);
}

#[test]
fn hijos_y_padre() {
    let e = Entorno::nuevo();
    let g = e
        .cfg
        .relacionados("clin.doc", 1, Direccion::Hijos, None)
        .unwrap();
    assert_eq!(g.len(), 2);
    // Tag compuesto: por prefijo, como SEEK; sin el borrado.
    assert_eq!(g[0].tabla, "clin.det");
    assert_eq!(recnos(&g[0]), [1, 2]);
    assert!(matches!(g[0].busqueda.via, Via::Indice { .. }));
    // Hija más ancha y sin índice: recorriendo.
    assert_eq!(recnos(&g[1]), [1, 4]);
    assert!(matches!(g[1].busqueda.via, Via::Recorrido { .. }));

    // De la hija al padre: la clave compuesta se corta a la del tag.
    let g = e
        .cfg
        .relacionados("clin.det", 3, Direccion::Padre, None)
        .unwrap();
    assert_eq!(recnos(&g[0]), [2]);
    // Padre borrado: no está.
    let g = e
        .cfg
        .relacionados("clin.det", 4, Direccion::Padre, Some("doc_det"))
        .unwrap();
    assert!(g[0].busqueda.registros.is_empty());
    // Clave en blanco: nada.
    let g = e
        .cfg
        .relacionados("clin.lin", 3, Direccion::Padre, None)
        .unwrap();
    assert!(g[0].busqueda.registros.is_empty());
}

#[test]
fn relacion_declarada_entre_fuentes() {
    let e = Entorno::nuevo();
    let g = e
        .cfg
        .relacionados("lab.ordenes", 1, Direccion::Hijos, None)
        .unwrap();
    assert_eq!(g[0].tabla, "clin.guias");
    assert_eq!(recnos(&g[0]), [1]);
    let g = e
        .cfg
        .relacionados("clin.guias", 2, Direccion::Padre, None)
        .unwrap();
    assert_eq!(g[0].tabla, "lab.ordenes");
    assert_eq!(recnos(&g[0]), [2]);
}

#[test]
fn desde_la_copia_de_pruebas_se_leen_copias() {
    let e = Entorno::nuevo();
    let g = e
        .cfg
        .relacionados("clin_prueba.guias", 1, Direccion::Padre, None)
        .unwrap();
    assert_eq!(g[0].tabla, "lab_prueba.ordenes");
    assert_eq!(recnos(&g[0]), [2], "L1 está en el registro 2 de la copia");
    let rels = e.cfg.relaciones("clin_prueba").unwrap();
    assert!(rels.iter().all(|r| r.padre.fuente.ends_with("_prueba")));
    assert!(rels.iter().all(|r| r.hija.fuente.ends_with("_prueba")));
    // Desde producción, nunca una copia.
    let g = e
        .cfg
        .relacionados("clin.guias", 1, Direccion::Padre, None)
        .unwrap();
    assert_eq!(g[0].tabla, "lab.ordenes");
}

#[test]
fn comprobar_cuenta_los_huerfanos() {
    let e = Entorno::nuevo();
    let c = e.cfg.comprobar_relaciones("clin", None).unwrap();
    let resumen: Vec<(&str, u64, u64, u64)> = c
        .iter()
        .map(|c| {
            (
                c.relacion.nombre.as_str(),
                c.hijos,
                c.sin_padre,
                c.sin_clave,
            )
        })
        .collect();
    assert_eq!(
        resumen,
        [
            ("doc_det", 4, 1, 0),
            ("doc_lin", 3, 0, 1),
            ("orden_guias", 3, 1, 0),
            ("orden_guias_expr", 3, 3, 0)
        ]
    );
    assert_eq!(c[0].ejemplos, [(4, "D9".to_string())]);
    assert!(!c[0].correcta() && c[1].correcta());
}

#[test]
fn errores() {
    let e = Entorno::nuevo();
    let relacion = |r: Result<_, Error>| match r {
        Err(Error::Relacion(m)) => m,
        otro => panic!("se esperaba Error::Relacion: {otro:?}"),
    };
    let m = relacion(
        e.cfg
            .relacionados("clin.doc", 1, Direccion::Hijos, Some("no_existe")),
    );
    assert!(m.contains("no_existe"), "{m}");
    let m = relacion(
        e.cfg
            .relacionados("clin.doc", 1, Direccion::Padre, Some("doc_det")),
    );
    assert!(m.contains("hija"), "{m}");

    let base = tempfile::tempdir().unwrap();
    for (texto, esperado) in [
        (
            "padre = \"lab.ordenes\"\nhija = \"clin.guias.X\"",
            "fuente.tabla.campo",
        ),
        (
            "padre = \"otra.ordenes.X\"\nhija = \"clin.guias.X\"",
            "otra",
        ),
    ] {
        let toml = format!("[fuentes.clin]\nruta = \"c\"\n[fuentes.lab]\nruta = \"l\"\n[[relacion]]\nnombre = \"r\"\n{texto}\n");
        match Configuracion::desde_toml(&toml, base.path()) {
            Err(Error::Configuracion(m)) => assert!(m.contains(esperado), "{m}"),
            otro => panic!("se esperaba error: {otro:?}"),
        }
    }
    let doble = "[fuentes.clin]\nruta = \"c\"\n[[relacion]]\nnombre = \"r\"\npadre = \"clin.a.X\"\nhija = \"clin.b.X\"\n[[relacion]]\nnombre = \"R\"\npadre = \"clin.a.X\"\nhija = \"clin.c.X\"\n";
    assert!(Configuracion::desde_toml(doble, base.path()).is_err());
}

#[test]
fn clave_declarada_como_expresion() {
    let e = Entorno::nuevo();
    // PADL(ALLTRIM("L1"),4,"0") = "00L1": no casa con "L1".
    let g = e
        .cfg
        .relacionados("lab.ordenes", 1, Direccion::Hijos, Some("orden_guias_expr"))
        .unwrap();
    assert!(g[0].busqueda.registros.is_empty());
    assert!(matches!(g[0].busqueda.via, Via::Recorrido { .. }));
    // Del hijo al padre: la clave calculada se busca en el campo.
    let g = e
        .cfg
        .relacionados("clin.guias", 1, Direccion::Padre, Some("orden_guias_expr"))
        .unwrap();
    assert_eq!(g[0].clave, madriguera::Valor::Texto("00L1".into()));
}
