//! Escritura en fuentes de pruebas (fases 5a a 5c): cambios de campos, memos
//! y claves de índice, bajas y recuperaciones, y todo lo que se debe
//! rechazar.

mod comun;

use std::path::{Path, PathBuf};

use chrono::{Datelike, NaiveDate};
use comun::cdx::{ConstructorCdx, TagDef};
use comun::{ConstructorDbf, ConstructorFpt};
use madriguera::dbf::{TABLA_CDX, TABLA_DBC, TABLA_MEMO};
use madriguera::{Auditoria, Configuracion, Ejecucion, Error, Escritor, Tabla, TratoNulo, Valor};
use rust_decimal::Decimal;

const CONFIG: &str = r#"
[fuentes.prod]
ruta = "prod"

[fuentes.prueba]
ruta = "prueba"
modo = "escritura"
prueba_de = "prod"
"#;

struct Entorno {
    dir: tempfile::TempDir,
    cfg: Configuracion,
}

impl Entorno {
    fn nuevo() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("prod")).unwrap();
        std::fs::create_dir(dir.path().join("prueba")).unwrap();
        let cfg = Configuracion::desde_toml(CONFIG, dir.path()).unwrap();
        Self { dir, cfg }
    }
    fn carpeta(&self) -> PathBuf {
        self.dir.path().join("prueba")
    }
    fn abrir(&self, tabla: &str) -> Escritor {
        self.cfg
            .abrir_escritura(&format!("prueba.{tabla}"))
            .unwrap()
    }
}

/// Tabla con índice sobre NUM_DOC: 5 registros, el 3 borrado.
fn tabla_con_indice(dir: &Path, tags: Vec<TagDef>) -> PathBuf {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 6, 0)
        .campo("NOMBRE", b'C', 10, 0)
        .campo("IMPORTE", b'N', 8, 2)
        .campo("FECHA", b'D', 8, 0)
        .campo("PAGADO", b'L', 1, 0);
    t.flags = TABLA_CDX;
    for i in 1..=5u32 {
        let doc = format!("D{i:05}");
        let bandera = if i == 3 { b'*' } else { b' ' };
        t = t.registro(
            bandera,
            &[doc.as_bytes(), b"ANA", b"   10.00", b"20260101", b"F"],
        );
    }
    let ruta = t.escribir(dir, "docs.dbf");
    let mut c = ConstructorCdx::nuevo(5);
    for tag in tags {
        c = c.tag(tag);
    }
    c.escribir(dir, "docs.cdx");
    ruta
}

fn tag_doc() -> TagDef {
    let mut t = TagDef::nuevo("NUM_DOC", "NUM_DOC", 6, b' ');
    for i in 1..=5u32 {
        t = t.entrada(format!("D{i:05}").as_bytes(), i);
    }
    t
}

fn indice_correcto(t: &Tabla) -> bool {
    let i = t.indice().unwrap().unwrap();
    i.tags()
        .iter()
        .all(|tag| i.validar(t, tag, 5).unwrap().correcto())
}

fn texto(s: &str) -> Valor {
    Valor::Texto(s.into())
}

fn numero(s: &str) -> Valor {
    Valor::Numero(s.parse::<Decimal>().unwrap())
}

/// Posiciones de los bytes distintos entre dos archivos del mismo tamaño.
fn bytes_distintos(a: &[u8], b: &[u8]) -> Vec<usize> {
    assert_eq!(a.len(), b.len(), "el tamaño del archivo cambió");
    a.iter()
        .zip(b)
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn cambio_de_campos_libres() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_cambios().is_none());
    assert!(w.campos_bloqueados().is_empty());

    let c = w
        .cambiar(
            2,
            &[("nombre", texto("Peña")), ("IMPORTE", numero("-3.5"))],
            None,
            Ejecucion::Aplicar,
        )
        .unwrap();
    assert!(c.escrito);
    assert_eq!(c.diferencias().len(), 2);

    let despues = std::fs::read(&ruta).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let lc = t.cabecera().longitud_cabecera;
    let lr = t.cabecera().longitud_registro;
    let registro2 = lc + lr..lc + 2 * lr;
    for i in bytes_distintos(&antes, &despues) {
        assert!(
            (1..=3).contains(&i) || registro2.contains(&i),
            "byte {i} fuera del registro 2 y de la fecha de cabecera"
        );
    }
    let hoy = chrono::Local::now().date_naive();
    assert_eq!(
        &despues[1..4],
        &[(hoy.year() % 100) as u8, hoy.month() as u8, hoy.day() as u8]
    );
    assert_eq!(*despues.last().unwrap(), 0x1A);

    let r = t.registro(2).unwrap();
    assert_eq!(r.valor("NOMBRE"), Some(&texto("Peña")));
    assert_eq!(r.valor("IMPORTE"), Some(&numero("-3.50")));
    assert_eq!(&despues[lc + lr + 17..lc + lr + 25], b"   -3.50");
    assert!(indice_correcto(&t));
}

#[test]
fn simular_no_toca_el_archivo() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("docs");
    let c = w
        .cambiar(1, &[("NOMBRE", texto("LUIS"))], None, Ejecucion::Simular)
        .unwrap();
    assert!(!c.escrito);
    assert_eq!(c.despues.valor("NOMBRE"), Some(&texto("LUIS")));
    let b = w.borrar(1, None, Ejecucion::Simular).unwrap();
    assert!(b.despues.borrado && !b.escrito);
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
}

#[test]
fn sin_cambios_no_escribe() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("docs");
    let c = w
        .cambiar(1, &[("NOMBRE", texto("ANA"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(!c.escrito);
    let r = w.recuperar(1, None, Ejecucion::Aplicar).unwrap();
    assert!(!r.escrito);
    assert_eq!(std::fs::read(&ruta).unwrap(), antes, "ni siquiera la fecha");
}

#[test]
fn baja_y_recuperacion() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    assert!(w.recuperar(3, None, Ejecucion::Aplicar).unwrap().escrito);
    let t = Tabla::abrir(&ruta).unwrap();
    assert!(t.registro(1).unwrap().borrado);
    assert!(!t.registro(3).unwrap().borrado);
    let bytes = std::fs::read(&ruta).unwrap();
    let lc = t.cabecera().longitud_cabecera;
    let lr = t.cabecera().longitud_registro;
    assert_eq!(bytes[lc], b'*');
    assert_eq!(bytes[lc + 2 * lr], b' ');
    assert!(indice_correcto(&t));
}

fn sin_permiso(r: Result<madriguera::Cambio, Error>) -> String {
    match r {
        Err(Error::EscrituraNoPermitida { motivo, .. }) => motivo,
        otro => panic!("se esperaba EscrituraNoPermitida: {otro:?}"),
    }
}

fn tag_nombre() -> TagDef {
    let mut t = TagDef::nuevo("NOMBRE", "UPPER(NOMBRE)+NUM_DOC", 16, b' ');
    for i in 1..=5u32 {
        t = t.entrada(format!("ANA       D{i:05}").as_bytes(), i);
    }
    t
}

fn claves(t: &Tabla, tag: &str) -> Vec<(Vec<u8>, u32)> {
    let i = t.indice().unwrap().unwrap();
    let mut v = Vec::new();
    i.archivo()
        .recorrer(&i.tag(tag).unwrap().tag, &mut |k, r| {
            v.push((k.to_vec(), r));
            Ok(madriguera::cdx::Control::Seguir)
        })
        .unwrap();
    v
}

#[test]
fn campo_indexado_actualiza_el_cdx() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc(), tag_nombre()]);
    let cdx = e.carpeta().join("docs.cdx");
    let antes = std::fs::read(&cdx).unwrap();
    let mut w = e.abrir("docs");
    assert!(w.campos_bloqueados().is_empty());

    // Simular no toca nada.
    let c = w
        .cambiar(1, &[("NOMBRE", texto("zoe"))], None, Ejecucion::Simular)
        .unwrap();
    assert!(!c.escrito);
    assert_eq!(std::fs::read(&cdx).unwrap(), antes);

    w.cambiar(1, &[("NOMBRE", texto("zoe"))], None, Ejecucion::Aplicar)
        .unwrap();
    w.cambiar(
        4,
        &[("IMPORTE", numero("1")), ("NUM_DOC", texto("A00009"))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    // El registro 3 está borrado: su clave se mantiene igual.
    w.cambiar(3, &[("NOMBRE", texto("bea"))], None, Ejecucion::Aplicar)
        .unwrap();

    let t = Tabla::abrir(&ruta).unwrap();
    assert!(indice_correcto(&t));
    let doc: Vec<u32> = claves(&t, "NUM_DOC").iter().map(|e| e.1).collect();
    assert_eq!(doc, [4, 1, 2, 3, 5]);
    let nom: Vec<u32> = claves(&t, "NOMBRE").iter().map(|e| e.1).collect();
    assert_eq!(nom, [4, 2, 5, 3, 1]);
    assert_eq!(std::fs::metadata(&cdx).unwrap().len(), antes.len() as u64);
    // Contador de cambios de la cabecera: uno por escritura, big-endian.
    assert_eq!(&antes[8..12], &[0, 0, 0, 0]);
    assert_eq!(&std::fs::read(&cdx).unwrap()[8..12], &[0, 0, 0, 3]);
}

#[test]
fn muchos_cambios_de_clave_con_divisiones() {
    let e = Entorno::nuevo();
    let n = 150u32;
    let mut t = ConstructorDbf::vfp()
        .campo("COD", b'C', 12, 0)
        .campo("NOTA", b'C', 4, 0);
    t.flags = TABLA_CDX;
    let mut tag = TagDef::nuevo("COD", "COD", 12, b' ');
    let clave = |x: u64| format!("{:03}K{:08}", x % 997, x % 7919);
    for r in 1..=n {
        let c = clave(u64::from(r) * 7919);
        t = t.registro(b' ', &[c.as_bytes(), b"x"]);
        tag = tag.entrada(c.as_bytes(), r);
    }
    let ruta = t.escribir(&e.carpeta(), "cods.dbf");
    // Hojas de 3 claves: árbol de varios niveles.
    ConstructorCdx::nuevo(3)
        .tag(tag)
        .escribir(&e.carpeta(), "cods.cdx");
    let mut w = e.abrir("cods");
    let mut semilla = 12345u64;
    for paso in 1..=400 {
        semilla = semilla * 16807 % 2_147_483_647;
        let r = 1 + (semilla % u64::from(n)) as u32;
        let nueva = if paso % 7 == 0 {
            // Clave repetida, la de otro registro.
            let otro = 1 + (semilla / 7 % u64::from(n)) as u32;
            match &w.tabla().registro(otro).unwrap().valores[0] {
                Valor::Texto(s) => s.clone(),
                v => panic!("{v:?}"),
            }
        } else {
            clave(semilla)
        };
        w.cambiar(r, &[("COD", texto(&nueva))], None, Ejecucion::Aplicar)
            .unwrap_or_else(|e| panic!("paso {paso}: {e}"));
        if paso % 50 == 0 {
            let t = Tabla::abrir(&ruta).unwrap();
            assert!(indice_correcto(&t), "paso {paso}");
            assert_eq!(claves(&t, "COD").len(), n as usize, "paso {paso}");
        }
    }
}

#[test]
fn candidato_no_admite_claves_repetidas() {
    let e = Entorno::nuevo();
    let mut doc = tag_doc();
    doc.opciones |= 0x04; // CANDIDATE
    let ruta = tabla_con_indice(&e.carpeta(), vec![doc]);
    let dbf = std::fs::read(&ruta).unwrap();
    let cdx = std::fs::read(e.carpeta().join("docs.cdx")).unwrap();
    let mut w = e.abrir("docs");
    // También contra un registro borrado (el 3), como VFP.
    for otro in ["D00002", "D00003"] {
        match w.cambiar(1, &[("NUM_DOC", texto(otro))], None, Ejecucion::Aplicar) {
            Err(Error::ValorNoValido { motivo, .. }) => {
                assert!(motivo.contains("candidato"), "{motivo}")
            }
            r => panic!("se esperaba ValorNoValido: {r:?}"),
        }
    }
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf);
    assert_eq!(std::fs::read(e.carpeta().join("docs.cdx")).unwrap(), cdx);
    // Su propia clave no cuenta.
    assert!(
        w.cambiar(
            1,
            &[("NUM_DOC", texto("D00001")), ("NOMBRE", texto("X"))],
            None,
            Ejecucion::Aplicar
        )
        .unwrap()
        .escrito
    );
}

#[test]
fn indice_desactualizado_no_se_toca() {
    let e = Entorno::nuevo();
    // El índice dice que el registro 1 tiene la clave Z00001.
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 6, b' ');
    for i in 1..=5u32 {
        let k = if i == 1 {
            "Z00001".to_string()
        } else {
            format!("D{i:05}")
        };
        doc = doc.entrada(k.as_bytes(), i);
    }
    let ruta = tabla_con_indice(&e.carpeta(), vec![doc]);
    let dbf = std::fs::read(&ruta).unwrap();
    let cdx = std::fs::read(e.carpeta().join("docs.cdx")).unwrap();
    let mut w = e.abrir("docs");
    let r = w.cambiar(1, &[("NUM_DOC", texto("A00001"))], None, Ejecucion::Aplicar);
    assert!(matches!(r, Err(Error::IndiceInvalido { .. })), "{r:?}");
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf, "nada escrito a medias");
    assert_eq!(std::fs::read(e.carpeta().join("docs.cdx")).unwrap(), cdx);
}

fn tag_unico_nombre() -> TagDef {
    // UNIQUE: todos se llaman ANA y solo el 1 está en el tag.
    let mut t = TagDef::nuevo("UNOM", "NOMBRE", 10, b' ');
    t.opciones |= 0x01;
    t.entrada(b"ANA", 1)
}

fn tags_de(ruta: &Path, tag: &str) -> Vec<(String, u32)> {
    claves(&Tabla::abrir(ruta).unwrap(), tag)
        .into_iter()
        .map(|(k, r)| (String::from_utf8_lossy(&k).trim_end().to_string(), r))
        .collect()
}

#[test]
fn tags_descendentes_se_mantienen() {
    let e = Entorno::nuevo();
    let mut desc = tag_doc();
    desc.nombre = "DDOC".into();
    desc.descendente = true;
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc(), desc]);
    let mut w = e.abrir("docs");
    assert!(
        w.campos_bloqueados().is_empty(),
        "{:?}",
        w.campos_bloqueados()
    );
    w.cambiar(2, &[("NUM_DOC", texto("D00009"))], None, Ejecucion::Aplicar)
        .unwrap();
    w.agregar(&[("NUM_DOC", texto("D00000"))], Ejecucion::Aplicar)
        .unwrap();
    // De mayor a menor (el árbol, ascendente como el de VFP).
    let r: Vec<u32> = tags_de(&ruta, "DDOC").iter().map(|x| x.1).collect();
    assert_eq!(r, [2, 5, 4, 3, 1, 6]);
    assert!(indice_correcto(&Tabla::abrir(&ruta).unwrap()));
}

#[test]
fn tag_unique_como_vfp() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc(), tag_unico_nombre()]);
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_altas().is_none());
    assert!(w.campos_bloqueados().is_empty());
    // Uno que no está en el tag, a una clave nueva: entra.
    w.cambiar(2, &[("NOMBRE", texto("LUIS"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(
        tags_de(&ruta, "UNOM"),
        [("ANA".into(), 1), ("LUIS".into(), 2)]
    );
    // El que tiene ANA, a una clave que ya está: su entrada sale y ningún
    // otro ANA ocupa su lugar.
    w.cambiar(1, &[("NOMBRE", texto("LUIS"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(tags_de(&ruta, "UNOM"), [("LUIS".into(), 2)]);
    // Altas: una clave que falta entra; una que ya está, no.
    w.agregar(&[("NOMBRE", texto("ANA"))], Ejecucion::Aplicar)
        .unwrap();
    w.agregar(&[("NOMBRE", texto("LUIS"))], Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(
        tags_de(&ruta, "UNOM"),
        [("ANA".into(), 6), ("LUIS".into(), 2)]
    );
    assert!(indice_correcto(&Tabla::abrir(&ruta).unwrap()));
    // Lectura: pedido por su nombre da lo del tag, como SET ORDER en VFP; por
    // campo no se usa (no tiene todos los registros).
    use madriguera::{Criterio, ModoBusqueda, Sobre, Via};
    let t = Tabla::abrir(&ruta).unwrap();
    let b = t
        .buscar(
            Sobre::Tag("UNOM"),
            &Criterio::Prefijo(String::new()),
            ModoBusqueda::Indice,
        )
        .unwrap();
    let n: Vec<u32> = b.registros.iter().map(|r| r.numero).collect();
    assert_eq!(n, [6, 2]);
    let b = t
        .buscar(
            Sobre::Campo("NOMBRE"),
            &Criterio::Igual(texto("LUIS")),
            ModoBusqueda::Auto,
        )
        .unwrap();
    assert!(matches!(b.via, Via::Recorrido { .. }));
    assert_eq!(b.registros.len(), 3);
}

#[test]
fn tags_for_se_mantienen() {
    let e = Entorno::nuevo();
    let mut activos = TagDef::nuevo("ACTIVOS", "NUM_DOC", 6, b' ');
    activos.opciones |= 0x08;
    activos.filtro = Some("!DELETED()".into());
    for i in [1u32, 2, 4, 5] {
        activos = activos.entrada(format!("D{i:05}").as_bytes(), i);
    }
    let mut pagados = TagDef::nuevo("PAGADOS", "NUM_DOC", 6, b' ');
    pagados.opciones |= 0x08;
    pagados.filtro = Some("PAGADO".into());
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc(), activos, pagados]);
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_bajas().is_none() && w.bloqueo_recuperar().is_none());
    assert!(w.campos_bloqueados().is_empty());
    let n = |t: &str| -> Vec<u32> { tags_de(&ruta, t).iter().map(|x| x.1).collect() };

    // DELETE y RECALL sacan y meten la clave en el tag con !DELETED().
    let antes = std::fs::read(ruta.with_extension("cdx")).unwrap();
    assert!(!w.borrar(1, None, Ejecucion::Simular).unwrap().escrito);
    assert_eq!(std::fs::read(ruta.with_extension("cdx")).unwrap(), antes);
    w.borrar(1, None, Ejecucion::Aplicar).unwrap();
    w.recuperar(3, None, Ejecucion::Aplicar).unwrap();
    assert_eq!(n("ACTIVOS"), [2, 3, 4, 5]);

    // El filtro de un campo: entra y sale al cambiarlo.
    w.cambiar(
        2,
        &[("PAGADO", Valor::Logico(true))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    w.cambiar(
        4,
        &[("PAGADO", Valor::Logico(true))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    assert_eq!(n("PAGADOS"), [2, 4]);
    w.cambiar(
        2,
        &[("PAGADO", Valor::Logico(false))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    // Cambiar la clave de uno que está.
    w.cambiar(4, &[("NUM_DOC", texto("A00001"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(tags_de(&ruta, "PAGADOS"), [("A00001".into(), 4)]);
    // Un alta que no cumple el filtro no entra; una que sí, entra.
    w.agregar(&[("NUM_DOC", texto("D00006"))], Ejecucion::Aplicar)
        .unwrap();
    w.agregar(
        &[
            ("NUM_DOC", texto("D00007")),
            ("PAGADO", Valor::Logico(true)),
        ],
        Ejecucion::Aplicar,
    )
    .unwrap();
    assert_eq!(n("PAGADOS"), [4, 7]);
    assert_eq!(n("ACTIVOS"), [4, 2, 3, 5, 6, 7]);
    assert!(indice_correcto(&Tabla::abrir(&ruta).unwrap()));
    // Un tag FOR pedido por su nombre: solo los registros que cumplen el filtro.
    use madriguera::{Criterio, ModoBusqueda, Sobre};
    let t = Tabla::abrir(&ruta).unwrap();
    for modo in [ModoBusqueda::Indice, ModoBusqueda::Auto] {
        let b = t
            .buscar(
                Sobre::Tag("PAGADOS"),
                &Criterio::Prefijo(String::new()),
                modo,
            )
            .unwrap();
        let mut r: Vec<u32> = b.registros.iter().map(|r| r.numero).collect();
        r.sort_unstable();
        assert_eq!(r, [4, 7], "{modo:?}");
    }
}

#[test]
fn unique_con_filtro_sigue_bloqueado() {
    let e = Entorno::nuevo();
    let mut t = tag_unico_nombre();
    t.opciones |= 0x08;
    t.filtro = Some("PAGADO".into());
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc(), t]);
    let antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_altas().unwrap().contains("UNIQUE"));
    let m = sin_permiso(w.cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar));
    assert!(m.contains("UNIQUE"), "{m}");
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
}

#[test]
fn expresion_desconocida_bloquea_toda_la_tabla() {
    let e = Entorno::nuevo();
    let mut raro = TagDef::nuevo("RARO", "MIFUNCION(NOMBRE)", 10, b' ');
    for i in 1..=5u32 {
        raro = raro.entrada(b"ANA", i);
    }
    tabla_con_indice(&e.carpeta(), vec![tag_doc(), raro]);
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_cambios().is_some());
    sin_permiso(w.cambiar(1, &[("IMPORTE", numero("1"))], None, Ejecucion::Aplicar));
    sin_permiso(w.borrar(1, None, Ejecucion::Aplicar));
}

#[test]
fn cdx_anunciado_y_ausente_bloquea() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    std::fs::remove_file(ruta.with_extension("cdx")).unwrap();
    let mut w = e.abrir("docs");
    sin_permiso(w.cambiar(1, &[("IMPORTE", numero("1"))], None, Ejecucion::Aplicar));
}

#[test]
fn solo_en_fuentes_de_escritura() {
    let e = Entorno::nuevo();
    tabla_con_indice(&e.dir.path().join("prod"), vec![tag_doc()]);
    match e.cfg.abrir_escritura("prod.docs") {
        Err(Error::Configuracion(m)) => assert!(m.contains("solo lectura"), "{m}"),
        otro => panic!("{otro:?}"),
    }
}

#[test]
fn valores_que_no_caben() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("docs");
    for (campo, v) in [
        ("NOMBRE", texto("demasiado largo")),
        ("IMPORTE", numero("123456.00")),
        ("IMPORTE", numero("1.005")),
        ("FECHA", texto("hoy")),
        ("PAGADO", Valor::Nulo),
    ] {
        match w.cambiar(1, &[(campo, v)], None, Ejecucion::Aplicar) {
            Err(Error::ValorNoValido { campo: c, .. }) => assert_eq!(c, campo),
            otro => panic!("{campo}: {otro:?}"),
        }
    }
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
}

#[test]
fn registro_distinto_del_esperado() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    let mut esperado = Tabla::abrir(&ruta).unwrap().registro(2).unwrap();
    // Válido mientras coincide.
    w.cambiar(
        2,
        &[("IMPORTE", numero("1"))],
        Some(&esperado),
        Ejecucion::Simular,
    )
    .unwrap();
    esperado.valores[1] = texto("OTRO");
    match w.cambiar(
        2,
        &[("IMPORTE", numero("1"))],
        Some(&esperado),
        Ejecucion::Aplicar,
    ) {
        Err(Error::RegistroCambio { numero: 2, .. }) => {}
        otro => panic!("{otro:?}"),
    }
    match w.borrar(
        3,
        Some(&Tabla::abrir(&ruta).unwrap().registro(2).unwrap()),
        Ejecucion::Aplicar,
    ) {
        Err(Error::RegistroCambio { numero: 3, .. }) => {}
        otro => panic!("{otro:?}"),
    }
}

#[test]
fn todos_los_tipos_ida_y_vuelta() {
    let e = Entorno::nuevo();
    ConstructorDbf::vfp()
        .campo("C", b'C', 5, 0)
        .campo("N", b'N', 7, 3)
        .campo("F", b'F', 6, 1)
        .campo("I", b'I', 4, 0)
        .campo("B", b'B', 8, 2)
        .campo("Y", b'Y', 8, 4)
        .campo("D", b'D', 8, 0)
        .campo("T", b'T', 8, 0)
        .campo("L", b'L', 1, 0)
        .registro(
            b' ',
            &[b"", b"", b"", &[0; 4], &[0; 8], &[0; 8], b"", &[0; 8], b" "],
        )
        .escribir(&e.carpeta(), "tipos.dbf");
    let mut w = e.abrir("tipos");
    let fecha = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
    let fh = fecha.and_hms_milli_opt(8, 30, 15, 125).unwrap();
    let valores = [
        ("C", texto("ñandú")),
        ("N", numero("-12.345")),
        ("F", numero("3.5")),
        ("I", Valor::Entero(-7)),
        ("B", Valor::Doble(2.75)),
        ("Y", Valor::Moneda("99.0001".parse().unwrap())),
        ("D", Valor::Fecha(fecha)),
        ("T", Valor::FechaHora(fh)),
        ("L", Valor::Logico(true)),
    ];
    let pares: Vec<(&str, Valor)> = valores.to_vec();
    w.cambiar(1, &pares, None, Ejecucion::Aplicar).unwrap();
    let r = Tabla::abrir(e.carpeta().join("tipos.dbf"))
        .unwrap()
        .registro(1)
        .unwrap();
    for (campo, v) in &valores {
        let leido = r.valor(campo).unwrap();
        match (v, leido) {
            (Valor::Numero(a), Valor::Numero(b)) => assert_eq!(a, b, "{campo}"),
            _ => assert_eq!(leido, v, "{campo}"),
        }
    }
    // Y en blanco.
    let blancos: Vec<(&str, Valor)> = ["C", "N", "D", "T", "L"]
        .iter()
        .map(|c| (*c, Valor::Vacio))
        .collect();
    w.cambiar(1, &blancos, None, Ejecucion::Aplicar).unwrap();
    let r = Tabla::abrir(e.carpeta().join("tipos.dbf"))
        .unwrap()
        .registro(1)
        .unwrap();
    for c in ["N", "D", "T", "L"] {
        assert_eq!(r.valor(c), Some(&Valor::Vacio), "{c}");
    }
    assert_eq!(r.valor("C"), Some(&texto("")));
}

#[test]
fn nulos_en_nullflags() {
    let e = Entorno::nuevo();
    // FECHA admite NULL (bit 0) y NOTA también (bit 1).
    ConstructorDbf::vfp()
        .campo_flags("FECHA", b'D', 8, 0, 0x02)
        .campo_flags("NOTA", b'C', 4, 0, 0x02)
        .campo_flags("_NullFlags", b'0', 1, 0, 0x05)
        .registro(b' ', &[b"20260101", b"x", &[0]])
        .escribir(&e.carpeta(), "nulos.dbf");
    let ruta = e.carpeta().join("nulos.dbf");
    let mut w = e.abrir("nulos");
    assert!(!w.campos_bloqueados().contains_key("_NULLFLAGS"));
    w.cambiar(1, &[("NOTA", Valor::Nulo)], None, Ejecucion::Aplicar)
        .unwrap();
    let r = Tabla::abrir(&ruta).unwrap().registro(1).unwrap();
    assert_eq!(r.valor("NOTA"), Some(&Valor::Nulo));
    assert_ne!(r.valor("FECHA"), Some(&Valor::Nulo));
    let t = Tabla::abrir(&ruta).unwrap();
    let nf = t.cabecera().longitud_cabecera + 1 + 8 + 4;
    let bytes = std::fs::read(&ruta).unwrap();
    assert_eq!(bytes[nf], 0b10);
    // Como VFP: el contenido del campo no se toca, solo el bit.
    assert_eq!(&bytes[nf - 4..nf], b"x   ");

    w.cambiar(1, &[("NOTA", texto("ok"))], None, Ejecucion::Aplicar)
        .unwrap();
    let r = Tabla::abrir(&ruta).unwrap().registro(1).unwrap();
    assert_eq!(r.valor("NOTA"), Some(&texto("ok")));
    assert_eq!(std::fs::read(&ruta).unwrap()[nf], 0);
}

#[test]
fn autoincrementales_y_memos_sin_fpt_no_se_cambian() {
    let e = Entorno::nuevo();
    ConstructorDbf::vfp()
        .campo("NOTA", b'M', 4, 0)
        .campo_flags("ID", b'I', 4, 0, 0x0C)
        .campo("X", b'C', 2, 0)
        .registro(b' ', &[&[0; 4], &[1, 0, 0, 0], b"a"])
        .escribir(&e.carpeta(), "memo.dbf");
    let mut w = e.abrir("memo");
    assert!(w.campos_bloqueados()["NOTA"].contains("no se encontró el archivo memo"));
    assert!(w.campos_bloqueados()["ID"].contains("autoincremental"));
    sin_permiso(w.cambiar(1, &[("ID", Valor::Entero(5))], None, Ejecucion::Aplicar));
    assert!(
        w.cambiar(1, &[("X", texto("b"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
}

// ----------------------------------------------------------------- memos

/// Tabla con memo: registro 1 con un memo de un bloque (8), registro 2 con
/// uno de dos bloques (9-10), registro 3 sin memo. Bloques de 64 bytes.
fn tabla_con_memos(dir: &Path) -> (PathBuf, PathBuf) {
    let mut fpt = ConstructorFpt::nuevo(64);
    let b1 = fpt.agregar(1, b"corto");
    let b2 = fpt.agregar(1, &[b'x'; 100]);
    assert_eq!((b1, b2), (8, 9));
    let ruta_fpt = fpt.escribir(dir, "notas.fpt");
    let mut t = ConstructorDbf::vfp()
        .campo("COD", b'C', 2, 0)
        .campo("NOTA", b'M', 4, 0);
    t.flags = TABLA_MEMO;
    let ruta = t
        .registro(b' ', &[b"01", &b1.to_le_bytes()])
        .registro(b' ', &[b"02", &b2.to_le_bytes()])
        .registro(b' ', &[b"03", &[0; 4]])
        .escribir(dir, "notas.dbf");
    (ruta, ruta_fpt)
}

fn puntero(ruta: &Path, numero: u32) -> u32 {
    let t = Tabla::abrir(ruta).unwrap();
    let nota = t
        .cabecera()
        .campos
        .iter()
        .find(|c| c.nombre == "NOTA")
        .unwrap();
    let o = t.cabecera().longitud_cabecera
        + (numero as usize - 1) * t.cabecera().longitud_registro
        + nota.desplazamiento;
    let b = std::fs::read(ruta).unwrap();
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn siguiente_libre(fpt: &Path) -> u32 {
    let b = std::fs::read(fpt).unwrap();
    u32::from_be_bytes(b[0..4].try_into().unwrap())
}

fn nota(ruta: &Path, numero: u32) -> Valor {
    Tabla::abrir(ruta)
        .unwrap()
        .registro(numero)
        .unwrap()
        .valor("NOTA")
        .unwrap()
        .clone()
}

#[test]
fn memo_en_el_sitio_si_cabe() {
    let e = Entorno::nuevo();
    let (ruta, fpt) = tabla_con_memos(&e.carpeta());
    let dbf_antes = std::fs::read(&ruta).unwrap();
    let fpt_antes = std::fs::read(&fpt).unwrap();
    let mut w = e.abrir("notas");
    assert!(!w.campos_bloqueados().contains_key("NOTA"));

    // 56 bytes es lo máximo que cabe en un bloque de 64.
    let largo = "y".repeat(56);
    let c = w
        .cambiar(1, &[("NOTA", texto(&largo))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(c.escrito);
    assert_eq!(c.despues.valor("NOTA"), Some(&texto(&largo)));
    assert_eq!(puntero(&ruta, 1), 8);
    assert_eq!(nota(&ruta, 1), texto(&largo));
    let fpt_despues = std::fs::read(&fpt).unwrap();
    assert_eq!(fpt_despues.len(), fpt_antes.len());
    // Solo cambia el bloque 8; el registro no cambia (salvo la fecha).
    assert_eq!(
        bytes_distintos(&fpt_antes, &fpt_despues).first(),
        Some(&(8 * 64 + 7))
    );
    assert!(bytes_distintos(&fpt_antes, &fpt_despues)
        .iter()
        .all(|&i| (8 * 64..9 * 64).contains(&i)));
    assert!(bytes_distintos(&dbf_antes, &std::fs::read(&ruta).unwrap())
        .iter()
        .all(|&i| (1..4).contains(&i)));

    // Más corto en un memo de dos bloques: sigue en el sitio y, como VFP,
    // solo se escriben cabecera y datos; el resto de las x se queda.
    w.cambiar(2, &[("NOTA", texto("breve"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(puntero(&ruta, 2), 9);
    assert_eq!(nota(&ruta, 2), texto("breve"));
    let f = std::fs::read(&fpt).unwrap();
    assert_eq!(&f[9 * 64..9 * 64 + 16], b"\0\0\0\x01\0\0\0\x05brevexxx");
    assert_eq!(f[9 * 64 + 107], b'x');
    assert_eq!(siguiente_libre(&fpt), 11);
}

#[test]
fn memo_al_final_si_no_cabe() {
    let e = Entorno::nuevo();
    let (ruta, fpt) = tabla_con_memos(&e.carpeta());
    let mut w = e.abrir("notas");
    assert_eq!(siguiente_libre(&fpt), 11);

    let largo = "z".repeat(57);
    w.cambiar(1, &[("NOTA", texto(&largo))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(puntero(&ruta, 1), 11);
    assert_eq!(siguiente_libre(&fpt), 13);
    assert_eq!(std::fs::metadata(&fpt).unwrap().len(), 13 * 64);
    assert_eq!(nota(&ruta, 1), texto(&largo));

    // Sin memo → memo nuevo al final.
    w.cambiar(3, &[("NOTA", texto("nuevo"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(puntero(&ruta, 3), 13);
    assert_eq!(siguiente_libre(&fpt), 14);
    assert_eq!(nota(&ruta, 3), texto("nuevo"));
    // Los demás siguen intactos.
    assert_eq!(nota(&ruta, 2), texto(&"x".repeat(100)));
}

#[test]
fn memo_vacio_deja_el_puntero_a_cero() {
    let e = Entorno::nuevo();
    let (ruta, fpt) = tabla_con_memos(&e.carpeta());
    let fpt_antes = std::fs::read(&fpt).unwrap();
    let mut w = e.abrir("notas");
    w.cambiar(2, &[("NOTA", Valor::Vacio)], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(puntero(&ruta, 2), 0);
    assert_eq!(nota(&ruta, 2), Valor::Vacio);
    assert_eq!(std::fs::read(&fpt).unwrap(), fpt_antes);
    // Vacío otra vez: nada que escribir.
    assert!(
        !w.cambiar(2, &[("NOTA", texto(""))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
}

#[test]
fn memo_igual_o_simulado_no_escribe() {
    let e = Entorno::nuevo();
    let (ruta, fpt) = tabla_con_memos(&e.carpeta());
    let dbf_antes = std::fs::read(&ruta).unwrap();
    let fpt_antes = std::fs::read(&fpt).unwrap();
    let mut w = e.abrir("notas");
    let c = w
        .cambiar(1, &[("NOTA", texto("corto"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(!c.escrito);
    let c = w
        .cambiar(
            1,
            &[("NOTA", texto(&"q".repeat(300)))],
            None,
            Ejecucion::Simular,
        )
        .unwrap();
    assert!(!c.escrito);
    assert_eq!(c.antes.valor("NOTA"), Some(&texto("corto")));
    assert_eq!(c.despues.valor("NOTA"), Some(&texto(&"q".repeat(300))));
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf_antes);
    assert_eq!(std::fs::read(&fpt).unwrap(), fpt_antes);
}

#[test]
fn memo_con_campos_normales_a_la_vez() {
    let e = Entorno::nuevo();
    let (ruta, _) = tabla_con_memos(&e.carpeta());
    let mut w = e.abrir("notas");
    w.cambiar(
        3,
        &[("COD", texto("33")), ("NOTA", texto("con código"))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    let r = Tabla::abrir(&ruta).unwrap().registro(3).unwrap();
    assert_eq!(r.valor("COD"), Some(&texto("33")));
    assert_eq!(r.valor("NOTA"), Some(&texto("con código")));
}

#[test]
fn memo_nulo_conserva_el_puntero() {
    let e = Entorno::nuevo();
    let mut fpt = ConstructorFpt::nuevo(64);
    let b = fpt.agregar(1, b"antes");
    fpt.escribir(&e.carpeta(), "nn.fpt");
    let mut t = ConstructorDbf::vfp()
        .campo_flags("NOTA", b'M', 4, 0, 0x02)
        .campo_flags("_NullFlags", b'0', 1, 0, 0x05);
    t.flags = TABLA_MEMO;
    let ruta = t
        .registro(b' ', &[&b.to_le_bytes(), &[0]])
        .escribir(&e.carpeta(), "nn.dbf");
    let mut w = e.abrir("nn");
    w.cambiar(1, &[("NOTA", Valor::Nulo)], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(nota(&ruta, 1), Valor::Nulo);
    assert_eq!(puntero(&ruta, 1), b);
    // Y de NULL a texto: se apaga el bit y el memo cabe en su bloque.
    w.cambiar(1, &[("NOTA", texto("después"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(nota(&ruta, 1), texto("después"));
    assert_eq!(puntero(&ruta, 1), b);
}

#[test]
fn memo_binario_y_general() {
    let e = Entorno::nuevo();
    let mut fpt = ConstructorFpt::nuevo(64);
    fpt.agregar(1, b"x");
    fpt.escribir(&e.carpeta(), "bin.fpt");
    let mut t = ConstructorDbf::vfp()
        .campo_flags("DATOS", b'M', 4, 0, 0x04)
        .campo("FOTO", b'G', 4, 0);
    t.flags = TABLA_MEMO;
    let ruta = t
        .registro(b' ', &[&[0; 4], &[0; 4]])
        .escribir(&e.carpeta(), "bin.dbf");
    let mut w = e.abrir("bin");
    assert!(w.campos_bloqueados()["FOTO"].contains("general o blob"));
    sin_permiso(w.cambiar(
        1,
        &[("FOTO", Valor::Binario(vec![1]))],
        None,
        Ejecucion::Aplicar,
    ));
    assert!(matches!(
        w.cambiar(1, &[("DATOS", texto("a"))], None, Ejecucion::Aplicar),
        Err(Error::ValorNoValido { .. })
    ));
    w.cambiar(
        1,
        &[("DATOS", Valor::Binario(vec![0, 1, 0xFF]))],
        None,
        Ejecucion::Aplicar,
    )
    .unwrap();
    assert_eq!(
        Tabla::abrir(&ruta)
            .unwrap()
            .registro(1)
            .unwrap()
            .valor("DATOS"),
        Some(&Valor::Binario(vec![0, 1, 0xFF]))
    );
}

#[test]
fn fpt_incoherente_no_se_amplia() {
    let e = Entorno::nuevo();
    let (ruta, fpt) = tabla_con_memos(&e.carpeta());
    // Datos más allá del siguiente bloque libre: otro proceso pudo escribir.
    let mut b = std::fs::read(&fpt).unwrap();
    b.extend_from_slice(&[7; 64]);
    std::fs::write(&fpt, &b).unwrap();
    let dbf_antes = std::fs::read(&ruta).unwrap();
    let mut w = e.abrir("notas");
    let m = sin_permiso(w.cambiar(3, &[("NOTA", texto("nuevo"))], None, Ejecucion::Aplicar));
    assert!(m.contains("no es coherente"), "{m}");
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf_antes);
    assert_eq!(std::fs::read(&fpt).unwrap(), b);
    // En el sitio sí se puede: no amplía el archivo.
    w.cambiar(1, &[("NOTA", texto("cabe"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(nota(&ruta, 1), texto("cabe"));
}

// ------------------------------------------------------------------- DBC

fn prop(id: u8, valor: &[u8]) -> Vec<u8> {
    let mut v = ((7 + valor.len()) as u32).to_le_bytes().to_vec();
    v.extend_from_slice(&[1, 0, id]);
    v.extend_from_slice(valor);
    v
}

/// DBC con la tabla `docs.dbf` (propiedades dadas) y su campo IMPORTE
/// (propiedades dadas).
fn dbc(dir: &Path, tabla: &[(u8, &[u8])], campo_importe: &[(u8, &[u8])]) {
    dbc_con_codigo(dir, tabla, campo_importe, None, &[]);
}

/// Propiedades de un objeto del DBC: (id, valor).
type Props<'a> = &'a [(u8, &'a [u8])];

/// Como [`dbc`], con procedimientos almacenados y otras tablas.
fn dbc_con_codigo(
    dir: &Path,
    tabla: &[(u8, &[u8])],
    campo_importe: &[(u8, &[u8])],
    codigo: Option<&str>,
    otras: &[(&str, Props)],
) {
    let mut fpt = ConstructorFpt::nuevo(64);
    let mut blob_tabla = prop(2, &[1]);
    blob_tabla.extend(prop(1, b"docs.dbf\0"));
    for (id, v) in tabla {
        blob_tabla.extend(prop(*id, v));
    }
    let b_tabla = fpt.agregar(1, &blob_tabla);
    let mut blob_campo = prop(56, b"Importe\0");
    for (id, v) in campo_importe {
        blob_campo.extend(prop(*id, v));
    }
    let b_campo = fpt.agregar(1, &blob_campo);
    let b_codigo = codigo.map_or(0, |c| fpt.agregar(1, c.as_bytes()));
    let b_otras: Vec<u32> = otras
        .iter()
        .map(|(nombre, props)| {
            let mut blob = prop(2, &[1]);
            blob.extend(prop(1, format!("{nombre}.dbf\0").as_bytes()));
            for (id, v) in *props {
                blob.extend(prop(*id, v));
            }
            fpt.agregar(1, &blob)
        })
        .collect();
    fpt.escribir(dir, "datos.dct");
    let fila = |id: i32, padre: i32, tipo: &str, nombre: &str, bloque: u32, codigo: u32| {
        (
            id.to_le_bytes(),
            padre.to_le_bytes(),
            tipo.to_string(),
            nombre.to_string(),
            bloque.to_le_bytes(),
            codigo.to_le_bytes(),
        )
    };
    let mut filas = vec![
        fila(1, 1, "Database", "Database", 0, 0),
        fila(2, 1, "Database", "StoredProceduresSource", 0, b_codigo),
        fila(3, 1, "Table", "docs", b_tabla, 0),
        fila(4, 3, "Field", "importe", b_campo, 0),
    ];
    for (i, ((nombre, _), b)) in otras.iter().zip(&b_otras).enumerate() {
        filas.push(fila(5 + i as i32, 1, "Table", nombre, *b, 0));
    }
    let mut d = ConstructorDbf::vfp()
        .campo("OBJECTID", b'I', 4, 0)
        .campo("PARENTID", b'I', 4, 0)
        .campo("OBJECTTYPE", b'C', 10, 0)
        .campo("OBJECTNAME", b'C', 128, 0)
        .campo("PROPERTY", b'M', 4, 0)
        .campo("CODE", b'M', 4, 0)
        .campo("RIINFO", b'C', 6, 0)
        .campo("USER", b'M', 4, 0);
    for (id, padre, tipo, nombre, bloque, codigo) in &filas {
        d = d.registro(
            b' ',
            &[
                id,
                padre,
                tipo.as_bytes(),
                nombre.as_bytes(),
                bloque,
                codigo,
                b"",
                &[0; 4],
            ],
        );
    }
    d.escribir(dir, "DATOS.DBC");
}

/// Tabla libre de índices que pertenece al DBC `datos.dbc`.
fn tabla_en_dbc(dir: &Path) {
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 10, 0)
        .campo("IMPORTE", b'N', 8, 2)
        .registro(b' ', &[b"ANA", b"    1.00"]);
    t.flags = TABLA_DBC;
    t.backlink = Some("datos.dbc".into());
    t.escribir(dir, "docs.dbf");
}

#[test]
fn dbc_sin_triggers_permite_escribir() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(
        &e.carpeta(),
        &[(7, b"comentario\0"), (20, b"nombre\0")],
        &[(54, b"9999\0")],
    );
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_cambios().is_none(), "{:?}", w.bloqueo_cambios());
    assert!(w.bloqueo_bajas().is_none());
    assert!(w.campos_bloqueados().is_empty());
    assert!(
        w.cambiar(1, &[("IMPORTE", numero("2"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
}

#[test]
fn dbc_con_triggers_de_integridad() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(
        &e.carpeta(),
        &[(16, b"__ri_delete_docs()\0"), (15, b"__ri_update_docs()\0")],
        &[],
    );
    let mut w = e.abrir("docs");
    let m = sin_permiso(w.cambiar(1, &[("IMPORTE", numero("2"))], None, Ejecucion::Aplicar));
    assert!(m.contains("__ri_update_docs()"), "{m}");
    let m = sin_permiso(w.borrar(1, None, Ejecucion::Aplicar));
    assert!(m.contains("__ri_delete_docs()"), "{m}");
}

#[test]
fn dbc_solo_con_trigger_de_delete() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(&e.carpeta(), &[(16, b"borrar()\0")], &[]);
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_cambios().is_none());
    sin_permiso(w.borrar(1, None, Ejecucion::Aplicar));
    assert!(
        w.cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
}

#[test]
fn dbc_con_regla_de_campo() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(&e.carpeta(), &[], &[(9, b"importe > 0\0")]);
    let mut w = e.abrir("docs");
    assert!(w.campos_bloqueados()["IMPORTE"].contains("importe > 0"));
    sin_permiso(w.cambiar(1, &[("IMPORTE", numero("2"))], None, Ejecucion::Aplicar));
    w.cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
        .unwrap();
}

#[test]
fn dbc_con_propiedad_desconocida_bloquea() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(&e.carpeta(), &[(99, b"?\0")], &[]);
    let w = e.abrir("docs");
    assert!(w.bloqueo_cambios().unwrap().contains("99"));
}

#[test]
fn dbc_ausente_bloquea() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    let w = e.abrir("docs");
    assert!(w.bloqueo_cambios().unwrap().contains("DBC"));
    assert!(w.bloqueo_bajas().is_some());
}

#[test]
fn fecha_hora_como_vfp_ida_y_vuelta() {
    let e = Entorno::nuevo();
    ConstructorDbf::vfp()
        .campo("T", b'T', 8, 0)
        .registro(b' ', &[&[0; 8]])
        .escribir(&e.carpeta(), "fh.dbf");
    let ruta = e.carpeta().join("fh.dbf");
    let hora = NaiveDate::from_ymd_opt(2026, 12, 10)
        .unwrap()
        .and_hms_opt(8, 30, 15)
        .unwrap();
    e.abrir("fh")
        .cambiar(
            1,
            &[("T", Valor::FechaHora(hora))],
            None,
            Ejecucion::Aplicar,
        )
        .unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let o = t.cabecera().longitud_cabecera + 1;
    let bytes = std::fs::read(&ruta).unwrap();
    // Lo mismo que escribió VFP 9 en la prueba diferencial.
    assert_eq!(
        &bytes[o..o + 8],
        &[0xC9, 0x8E, 0x25, 0x00, 0xD7, 0x25, 0xD3, 0x01]
    );
    // Y se lee como la hora exacta, no 08:30:14.999.
    assert_eq!(
        t.registro(1).unwrap().valor("T"),
        Some(&Valor::FechaHora(hora))
    );
}

// ----------------------------------------------------------------- altas

fn sin_permiso_alta(r: Result<madriguera::Alta, Error>) -> String {
    match r {
        Err(Error::EscrituraNoPermitida { motivo, .. }) => motivo,
        otro => panic!("se esperaba EscrituraNoPermitida: {otro:?}"),
    }
}

#[test]
fn alta_entra_en_todos_los_tags() {
    let e = Entorno::nuevo();
    let mut doc = tag_doc();
    doc.opciones |= 0x04; // CANDIDATE
    let ruta = tabla_con_indice(&e.carpeta(), vec![doc, tag_nombre()]);
    let cdx = e.carpeta().join("docs.cdx");
    let (dbf0, cdx0) = (std::fs::read(&ruta).unwrap(), std::fs::read(&cdx).unwrap());
    let mut w = e.abrir("docs");
    assert_eq!(w.bloqueo_altas(), None);

    let campos = [("NUM_DOC", texto("D00006")), ("NOMBRE", texto("bea"))];
    let a = w.agregar(&campos, Ejecucion::Simular).unwrap();
    assert_eq!((a.numero, a.escrito), (6, false));
    assert_eq!(a.registro.valor("NOMBRE"), Some(&texto("bea")));
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf0);
    assert_eq!(std::fs::read(&cdx).unwrap(), cdx0);

    // El candidato no admite una clave repetida, tampoco la de un borrado.
    for otro in ["D00002", "D00003"] {
        let r = w.agregar(&[("NUM_DOC", texto(otro))], Ejecucion::Aplicar);
        assert!(matches!(r, Err(Error::ValorNoValido { .. })), "{r:?}");
    }
    assert_eq!(std::fs::read(&ruta).unwrap(), dbf0);
    assert_eq!(std::fs::read(&cdx).unwrap(), cdx0);

    assert!(w.agregar(&campos, Ejecucion::Aplicar).unwrap().escrito);
    let dbf = std::fs::read(&ruta).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let (hl, rl) = (
        t.cabecera().longitud_cabecera,
        t.cabecera().longitud_registro,
    );
    assert_eq!(t.cabecera().registros_cabecera, 6);
    assert_eq!(dbf.len(), hl + 6 * rl + 1);
    assert_eq!(dbf[dbf.len() - 1], 0x1A);
    // Lo anterior no cambia salvo la cabecera (fecha y contador).
    assert!(bytes_distintos(&dbf0[..hl + 5 * rl], &dbf[..hl + 5 * rl])
        .iter()
        .all(|&i| (1..8).contains(&i)));
    // Los campos que no se dan, en blanco como VFP.
    let esperado = format!(" D00006{:<10}{}", "bea", " ".repeat(17));
    assert_eq!(&dbf[hl + 5 * rl..hl + 6 * rl], esperado.as_bytes());
    assert!(indice_correcto(&t));
    let doc: Vec<u32> = claves(&t, "NUM_DOC").iter().map(|e| e.1).collect();
    assert_eq!(doc, [1, 2, 3, 4, 5, 6]);
    let nom: Vec<u32> = claves(&t, "NOMBRE").iter().map(|e| e.1).collect();
    assert_eq!(nom, [1, 2, 3, 4, 5, 6]);
    assert_eq!(claves(&t, "NOMBRE")[5].0, b"BEA       D00006");
}

#[test]
fn alta_en_blanco_con_autoincremental_y_nulos() {
    let e = Entorno::nuevo();
    let mut c = ConstructorDbf::vfp()
        .campo_flags("ID", b'I', 4, 0, 0x0C)
        .campo("N", b'N', 5, 1)
        .campo("B", b'B', 8, 2)
        .campo("Y", b'Y', 8, 4)
        .campo("T", b'T', 8, 0)
        .campo("L", b'L', 1, 0)
        .campo_flags("CN", b'C', 3, 0, 0x02)
        .campo_flags("_NullFlags", b'0', 1, 0, 0x05);
    // Sin el 0x1A final, como una tabla recién creada por VFP.
    c.eof_final = false;
    let ruta = c.escribir(&e.carpeta(), "auto.dbf");
    // Siguiente valor 100, paso 5.
    let mut b = std::fs::read(&ruta).unwrap();
    b[32 + 19..32 + 24].copy_from_slice(&[100, 0, 0, 0, 5]);
    std::fs::write(&ruta, &b).unwrap();

    let mut w = e.abrir("auto");
    assert_eq!(w.bloqueo_altas(), None);
    let m = sin_permiso_alta(w.agregar(&[("ID", Valor::Entero(1))], Ejecucion::Aplicar));
    assert!(m.contains("autoincremental"), "{m}");
    assert_eq!(w.agregar(&[], Ejecucion::Aplicar).unwrap().numero, 1);
    let a = w
        .agregar(&[("CN", Valor::Nulo)], Ejecucion::Aplicar)
        .unwrap();
    assert_eq!(a.registro.valor("ID"), Some(&Valor::Entero(105)));

    let dbf = std::fs::read(&ruta).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let (hl, rl) = (
        t.cabecera().longitud_cabecera,
        t.cabecera().longitud_registro,
    );
    assert_eq!(dbf.len(), hl + 2 * rl + 1);
    assert_eq!(&dbf[32 + 19..32 + 24], &[110, 0, 0, 0, 5]);
    let mut blanco = vec![b' '];
    blanco.extend([100, 0, 0, 0]);
    blanco.extend(b"     ");
    blanco.extend([0; 16]); // B, Y
    blanco.extend([0; 8]); // T
    blanco.extend(b" ");
    blanco.extend(b"   ");
    blanco.push(0);
    assert_eq!(&dbf[hl..hl + rl], &blanco[..]);
    // NULL: el bit y el campo en blanco.
    assert_eq!(dbf[hl + 2 * rl - 1], 1);
    assert_eq!(t.registro(2).unwrap().valor("CN"), Some(&Valor::Nulo));
    assert_ne!(t.registro(1).unwrap().valor("CN"), Some(&Valor::Nulo));
}

#[test]
fn altas_bloqueadas() {
    let e = Entorno::nuevo();
    // Campos general: su blanco no se ha comprobado contra VFP.
    ConstructorDbf::vfp()
        .campo("G", b'G', 4, 0)
        .escribir(&e.carpeta(), "gen.dbf");
    assert!(e.abrir("gen").bloqueo_altas().unwrap().contains("general"));

    // Datos tras el último registro que la cabecera no cuenta.
    let mut c = ConstructorDbf::vfp().campo("X", b'C', 2, 0);
    c = c.registro(b' ', &[b"a"]).registro(b' ', &[b"b"]);
    c.registros_cabecera = Some(1);
    let ruta = c.escribir(&e.carpeta(), "cola.dbf");
    let antes = std::fs::read(&ruta).unwrap();
    let m = sin_permiso_alta(e.abrir("cola").agregar(&[], Ejecucion::Aplicar));
    assert!(m.contains("bytes"), "{m}");
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
}

// ------------------------------------------------------------- bloqueos

/// Otra apertura que toma los bytes de VFP, como haría FoxPro.
struct OtroUsuario(madriguera::es::ArchivoEscritura);

impl OtroUsuario {
    fn de(ruta: &Path) -> Self {
        Self(madriguera::es::ArchivoEscritura::abrir(ruta).unwrap())
    }
    fn bloquear(&self, byte: u64) {
        assert!(
            self.0.intentar_bloquear(byte, 1).unwrap(),
            "byte {byte:#x} libre"
        );
    }
    fn soltar(&self, byte: u64) {
        self.0.desbloquear(byte, 1).unwrap();
    }
    /// El motor no dejó nada bloqueado: se puede tomar todo el rango de VFP.
    fn todo_libre(&self) -> bool {
        let libre = self.0.intentar_bloquear(0x4000_0000, 0x4000_0000).unwrap();
        if libre {
            self.0.desbloquear(0x4000_0000, 0x4000_0000).unwrap();
        }
        libre
    }
}

fn bloqueado(r: Result<impl std::fmt::Debug, Error>, que: &str) {
    match r {
        Err(Error::Bloqueado { que: q, .. }) => assert!(q.contains(que), "{q}"),
        otro => panic!("se esperaba Bloqueado ({que}): {otro:?}"),
    }
}

#[test]
fn bytes_de_bloqueo_de_vfp() {
    use madriguera::bloqueo::*;
    assert_eq!(byte_registro(1), 0x7FFF_FFFD);
    assert_eq!(byte_registro(300), 0x7FFF_FED2);
    assert_eq!(BYTE_CABECERA, 0x7FFF_FFFE);
    assert_eq!(BYTE_INDICE, 0x7FFF_FFFE);
    assert_eq!(BYTE_MEMO, 0x4000_0000);
}

#[test]
fn respeta_los_bloqueos_de_registro_de_vfp() {
    use madriguera::bloqueo::byte_registro;
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    w.esperar_bloqueos(std::time::Duration::from_millis(50));
    let otro = OtroUsuario::de(&ruta);
    let antes = std::fs::read(&ruta).unwrap();

    otro.bloquear(byte_registro(2));
    bloqueado(
        w.cambiar(2, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar),
        "registro 2",
    );
    bloqueado(w.borrar(2, None, Ejecucion::Aplicar), "registro 2");
    assert_eq!(std::fs::read(&ruta).unwrap(), antes, "nada escrito");
    // Simular no bloquea, y otro registro sí se puede escribir.
    assert!(
        !w.cambiar(2, &[("NOMBRE", texto("X"))], None, Ejecucion::Simular)
            .unwrap()
            .escrito
    );
    assert!(
        w.cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    otro.soltar(byte_registro(2));
    assert!(w.borrar(2, None, Ejecucion::Aplicar).unwrap().escrito);
    assert!(otro.todo_libre(), "el motor soltó sus bloqueos");

    // FLOCK() de VFP cubre todos los registros y la cabecera.
    assert!(otro.0.intentar_bloquear(0x7999_99AD, 0x0666_6652).unwrap());
    bloqueado(w.recuperar(2, None, Ejecucion::Aplicar), "registro 2");
    bloqueado(w.agregar(&[], Ejecucion::Aplicar), "cabecera");
}

#[test]
fn respeta_los_bloqueos_de_indice_cabecera_y_memo() {
    use madriguera::bloqueo::*;
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let cdx = e.carpeta().join("docs.cdx");
    let mut w = e.abrir("docs");
    w.esperar_bloqueos(std::time::Duration::from_millis(50));
    let otro_cdx = OtroUsuario::de(&cdx);
    let otro_dbf = OtroUsuario::de(&ruta);

    // El índice bloqueado impide cambiar una clave, no un campo sin índice.
    otro_cdx.bloquear(BYTE_INDICE);
    bloqueado(
        w.cambiar(1, &[("NUM_DOC", texto("Z00001"))], None, Ejecucion::Aplicar),
        "índice",
    );
    assert!(
        w.cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    bloqueado(w.agregar(&[], Ejecucion::Aplicar), "índice");
    otro_cdx.soltar(BYTE_INDICE);

    // La cabecera bloqueada impide las altas.
    otro_dbf.bloquear(BYTE_CABECERA);
    bloqueado(w.agregar(&[], Ejecucion::Aplicar), "cabecera");
    otro_dbf.soltar(BYTE_CABECERA);
    assert_eq!(w.agregar(&[], Ejecucion::Aplicar).unwrap().numero, 6);
    assert!(otro_dbf.todo_libre() && otro_cdx.todo_libre());

    // El memo bloqueado impide escribir memos.
    let (ruta_m, fpt) = tabla_con_memos(&e.carpeta());
    let mut w = e.abrir("notas");
    w.esperar_bloqueos(std::time::Duration::from_millis(50));
    let otro_fpt = OtroUsuario::de(&fpt);
    otro_fpt.bloquear(BYTE_MEMO);
    let antes = std::fs::read(&ruta_m).unwrap();
    bloqueado(
        w.cambiar(3, &[("NOTA", texto("nuevo"))], None, Ejecucion::Aplicar),
        "memo",
    );
    assert_eq!(std::fs::read(&ruta_m).unwrap(), antes);
    otro_fpt.soltar(BYTE_MEMO);
    assert!(
        w.cambiar(3, &[("NOTA", texto("nuevo"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    assert!(otro_fpt.todo_libre());
}

#[test]
fn espera_a_que_suelten_el_bloqueo() {
    use madriguera::bloqueo::byte_registro;
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    w.esperar_bloqueos(std::time::Duration::from_secs(5));
    let otro = OtroUsuario::de(&ruta);
    otro.bloquear(byte_registro(4));
    let hilo = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        otro.soltar(byte_registro(4));
    });
    let inicio = std::time::Instant::now();
    assert!(
        w.cambiar(4, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    assert!(inicio.elapsed() >= std::time::Duration::from_millis(250));
    hilo.join().unwrap();
}

#[test]
fn indice_reconstruido_por_otro_no_se_toca() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let cdx = e.carpeta().join("docs.cdx");
    let mut w = e.abrir("docs");
    // Otro reconstruye el índice: la raíz del tag ya no está donde estaba.
    let mut b = std::fs::read(&cdx).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let cab = t
        .indice()
        .unwrap()
        .unwrap()
        .tag("NUM_DOC")
        .unwrap()
        .tag
        .offset_cabecera as usize;
    b[cab..cab + 4].copy_from_slice(&0x0010_0000u32.to_le_bytes());
    std::fs::write(&cdx, &b).unwrap();
    let antes = std::fs::read(&ruta).unwrap();
    let r = w.cambiar(1, &[("NUM_DOC", texto("A00001"))], None, Ejecucion::Aplicar);
    assert!(matches!(r, Err(Error::IndiceInvalido { .. })), "{r:?}");
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
    assert_eq!(std::fs::read(&cdx).unwrap(), b);
}

#[test]
fn adaptar_valores_sueltos() {
    let e = Entorno::nuevo();
    tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    ConstructorDbf::vfp()
        .campo_flags("FECHA", b'D', 8, 0, 0x02)
        .campo("CUANDO", b'T', 8, 0)
        .campo("MONTO", b'Y', 8, 4)
        .campo_flags("_NullFlags", b'0', 1, 0, 0x05)
        .registro(b' ', &[b"20260101", &[0; 8], &[0; 8], &[0]])
        .escribir(&e.carpeta(), "tipos.dbf");
    let w = e.abrir("docs");
    let a = |c: &str, v: Valor| w.adaptar(c, v, TratoNulo::OBlanco);
    assert_eq!(a("importe", texto(" 12.5 ")).unwrap(), numero("12.5"));
    assert_eq!(a("IMPORTE", Valor::Doble(0.1)).unwrap(), numero("0.1"));
    assert_eq!(a("IMPORTE", texto("")).unwrap(), Valor::Vacio);
    assert_eq!(
        a("FECHA", texto("2026-03-04")).unwrap(),
        Valor::Fecha(NaiveDate::from_ymd_opt(2026, 3, 4).unwrap())
    );
    let medianoche = NaiveDate::from_ymd_opt(2026, 3, 4)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    assert_eq!(
        a("FECHA", Valor::FechaHora(medianoche)).unwrap(),
        Valor::Fecha(medianoche.date())
    );
    assert_eq!(a("PAGADO", texto("t")).unwrap(), Valor::Logico(true));
    // Un texto en un campo de caracteres se queda tal cual.
    assert_eq!(a("NOMBRE", texto("12")).unwrap(), texto("12"));
    // NULL en un campo que no lo admite: en blanco, o NULL si es estricto.
    assert_eq!(a("FECHA", Valor::Nulo).unwrap(), Valor::Vacio);
    assert_eq!(
        w.adaptar("FECHA", Valor::Nulo, TratoNulo::Estricto)
            .unwrap(),
        Valor::Nulo
    );
    assert!(matches!(
        a("IMPORTE", texto("doce")),
        Err(Error::ValorNoValido { .. })
    ));
    assert!(matches!(
        a("FECHA", texto("04/03/2026")),
        Err(Error::ValorNoValido { .. })
    ));
    assert!(matches!(
        a("NOEXISTE", texto("x")),
        Err(Error::BusquedaInvalida(_))
    ));

    let w = e.abrir("tipos");
    let a = |c: &str, v: Valor| w.adaptar(c, v, TratoNulo::OBlanco);
    // Este FECHA sí admite NULL.
    assert_eq!(a("FECHA", Valor::Nulo).unwrap(), Valor::Nulo);
    assert_eq!(
        a("CUANDO", texto("2026-03-04T10:20:30")).unwrap(),
        Valor::FechaHora(medianoche.date().and_hms_opt(10, 20, 30).unwrap())
    );
    assert_eq!(
        a("CUANDO", texto("2026-03-04")).unwrap(),
        Valor::Fecha(medianoche.date())
    );
    assert_eq!(a("MONTO", Valor::Doble(1.25)).unwrap(), numero("1.25"));
}

#[test]
fn coincide_antes_de_escribir() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    // Mismos bytes que escribiría VFP: el relleno y la escala no importan.
    let r = w
        .coincide(
            2,
            &[
                ("NOMBRE", texto("ANA")),
                ("importe", numero("10")),
                ("PAGADO", Valor::Logico(false)),
            ],
        )
        .unwrap();
    assert_eq!(r.numero, 2);
    w.cambiar(2, &[("NOMBRE", texto("EVA"))], Some(&r), Ejecucion::Aplicar)
        .unwrap();

    let err = w.coincide(2, &[("NOMBRE", texto("ANA"))]).unwrap_err();
    match err {
        Error::RegistroCambio { numero, motivo, .. } => {
            assert_eq!(numero, 2);
            assert!(motivo.contains("NOMBRE"), "{motivo}");
        }
        otro => panic!("{otro:?}"),
    }
    // NULL solo coincide con NULL.
    assert!(matches!(
        w.coincide(2, &[("FECHA", Valor::Nulo)]),
        Err(Error::RegistroCambio { .. })
    ));
    assert!(matches!(
        w.coincide(2, &[("NOEXISTE", texto("x"))]),
        Err(Error::BusquedaInvalida(_))
    ));
    assert!(matches!(
        w.coincide(99, &[("NOMBRE", texto("x"))]),
        Err(Error::RegistroFueraDeRango { .. })
    ));
    let r = Tabla::abrir(&ruta).unwrap().registro(2).unwrap();
    assert_eq!(r.valor("NOMBRE"), Some(&texto("EVA")));
}

#[test]
fn auditoria_una_linea_por_escritura() {
    let e = Entorno::nuevo();
    tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let mut w = e.abrir("docs");
    let c = w
        .cambiar(1, &[("NOMBRE", texto("LUIS"))], None, Ejecucion::Aplicar)
        .unwrap();
    let informe = c.informe("prueba.docs", "cambiar", true);
    assert_eq!(informe["cambios"]["NOMBRE"]["antes"], "ANA");
    assert_eq!(informe["cambios"]["NOMBRE"]["despues"], "LUIS");
    assert_eq!(informe["borrado"]["despues"], false);
    let alta = w
        .agregar(&[("NUM_DOC", texto("D00006"))], Ejecucion::Simular)
        .unwrap();
    let informe_alta = alta.informe("prueba.docs", false);
    assert_eq!(informe_alta["recno"], 6);
    assert_eq!(informe_alta["valores"]["NUM_DOC"], "D00006");

    let ruta = e.dir.path().join("auditoria.jsonl");
    let a = Auditoria::nueva(&ruta);
    a.anotar(&informe, Some("laravel")).unwrap();
    a.anotar(&informe_alta, None).unwrap();
    let texto = std::fs::read_to_string(&ruta).unwrap();
    let lineas: Vec<serde_json::Value> = texto
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lineas.len(), 2);
    assert_eq!(lineas[0]["cliente"], "laravel");
    assert!(lineas[0]["fecha"].is_string());
    assert!(lineas[1].get("cliente").is_none());
}

/// Código RI del asistente: `docs` borra y actualiza en cascada `hijo` por
/// NOMBRE.
fn codigo_ri() -> String {
    let c = |tag: Option<&str>| madriguera::ri::Cascada {
        hija: "hijo".into(),
        tag_hija: tag.map(Into::into),
        expr_padre: "NOMBRE".into(),
        expr_hija: "NOMBRE".into(),
    };
    madriguera::ri::generar(
        "DATOS",
        &[madriguera::ri::TriggersTabla {
            tabla: "docs".into(),
            borrar: Some(vec![c(Some("nombre"))]),
            actualizar: Some(vec![c(None)]),
        }],
    )
}

const TRIGGERS_RI: &[(u8, &[u8])] = &[(16, b"__ri_delete_docs()\0"), (15, b"__ri_update_docs()\0")];

#[test]
fn ri_del_asistente_permite_cambios_sin_clave_y_recall() {
    let (e, _) = entorno_cascada(&[], "NOMBRE");
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_cambios().is_none(), "{:?}", w.bloqueo_cambios());
    // La clave ya no se bloquea: se propaga (fase 11).
    assert!(!w.campos_bloqueados().contains_key("NOMBRE"));
    assert_eq!(w.cascada_cambios().next().unwrap().hija, "hijo");
    assert!(w.bloqueo_recuperar().is_none());
    let c: Vec<_> = w.cascada_bajas().collect();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].hija, "hijo");
    assert!(
        w.cambiar(1, &[("IMPORTE", numero("2"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    assert!(!w.recuperar(1, None, Ejecucion::Aplicar).unwrap().escrito);
}

#[test]
fn ri_modificado_sigue_bloqueando() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    let codigo = codigo_ri().replacen("IF lcParentID<>lcOldParentID", "IF .T.", 1);
    dbc_con_codigo(&e.carpeta(), TRIGGERS_RI, &[], Some(&codigo), &[]);
    let mut w = e.abrir("docs");
    let m = sin_permiso(w.cambiar(1, &[("IMPORTE", numero("2"))], None, Ejecucion::Aplicar));
    assert!(m.contains("no es el del asistente"), "{m}");
    // VFP no dispara el trigger de update en DELETE ni en RECALL.
    assert!(w.bloqueo_recuperar().is_none());

    // Trigger con otro nombre que el del procedimiento.
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc_con_codigo(
        &e.carpeta(),
        &[(15, b"__ri_update_docs() AND .T.\0")],
        &[],
        Some(&codigo_ri()),
        &[],
    );
    assert!(e.abrir("docs").bloqueo_cambios().is_some());
}

/// `hijo.dbf` del DBC, con tag NOMBRE: ANA en 1, 3 (borrado) y 4; LUIS en 2
/// y 5.
fn tabla_hija(dir: &Path, expresion: &str) -> PathBuf {
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 10, 0)
        .campo("LIN", b'N', 3, 0);
    for (b, n, l) in [
        (b' ', "ANA", "  1"),
        (b' ', "LUIS", "  1"),
        (b'*', "ANA", "  9"),
        (b' ', "ANA", "  2"),
        (b' ', "LUIS", "  2"),
    ] {
        t = t.registro(b, &[n.as_bytes(), l.as_bytes()]);
    }
    t.flags = TABLA_DBC | TABLA_CDX;
    t.backlink = Some("datos.dbc".into());
    let ruta = t.escribir(dir, "hijo.dbf");
    let mut tag = TagDef::nuevo("NOMBRE", expresion, 10, b' ');
    for (k, r) in [("ANA", 1), ("ANA", 3), ("ANA", 4), ("LUIS", 2), ("LUIS", 5)] {
        tag = tag.entrada(k.as_bytes(), r);
    }
    ConstructorCdx::nuevo(5).tag(tag).escribir(dir, "hijo.cdx");
    ruta
}

/// `docs` (ANA) con los triggers RI del asistente y su hija `hijo`.
fn entorno_cascada(props_hija: &[(u8, &[u8])], expresion_tag: &str) -> (Entorno, PathBuf) {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    let hijo = tabla_hija(&e.carpeta(), expresion_tag);
    dbc_con_codigo(
        &e.carpeta(),
        TRIGGERS_RI,
        &[],
        Some(&codigo_ri()),
        &[("hijo", props_hija)],
    );
    (e, hijo)
}

fn banderas(ruta: &Path) -> String {
    let t = Tabla::abrir(ruta).unwrap();
    (1..=t.cabecera().registros_cabecera)
        .map(|n| {
            if t.registro(n).unwrap().borrado {
                '*'
            } else {
                '.'
            }
        })
        .collect()
}

#[test]
fn baja_en_cascada() {
    let (e, hijo) = entorno_cascada(&[], "NOMBRE");
    let docs = e.carpeta().join("docs.dbf");
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_bajas().is_none(), "{:?}", w.bloqueo_bajas());
    let (antes_docs, antes_hijo) = (std::fs::read(&docs).unwrap(), std::fs::read(&hijo).unwrap());

    let c = w.borrar(1, None, Ejecucion::Simular).unwrap();
    assert!(!c.escrito);
    let esperado = vec![
        madriguera::BajaEnCascada {
            tabla: "hijo".into(),
            numero: 1,
        },
        madriguera::BajaEnCascada {
            tabla: "hijo".into(),
            numero: 4,
        },
    ];
    assert_eq!(c.cascada, esperado);
    assert_eq!(std::fs::read(&docs).unwrap(), antes_docs);
    assert_eq!(std::fs::read(&hijo).unwrap(), antes_hijo);

    let c = w.borrar(1, None, Ejecucion::Aplicar).unwrap();
    assert!(c.escrito && c.despues.borrado);
    assert_eq!(c.cascada, esperado);
    let informe = c.informe("prueba.docs", "borrar", true);
    assert_eq!(informe["cascada"][1]["recno"], 4);
    assert_eq!(banderas(&docs), "*");
    assert_eq!(banderas(&hijo), "*.**.");
    // Solo cambian las banderas (y la fecha de la cabecera): el CDX no.
    let despues = std::fs::read(&hijo).unwrap();
    let t = Tabla::abrir(&hijo).unwrap();
    let cab = t.cabecera();
    let off = |n: usize| cab.longitud_cabecera + (n - 1) * cab.longitud_registro;
    let mut cambiados = bytes_distintos(&antes_hijo, &despues);
    cambiados.retain(|&b| !(1..4).contains(&b));
    assert_eq!(cambiados, vec![off(1), off(4)]);
    let i = t.indice().unwrap().unwrap();
    assert!(i
        .validar(&t, i.tag("NOMBRE").unwrap(), 5)
        .unwrap()
        .correcto());

    // Ya borrado: no hace nada.
    let c = w.borrar(1, None, Ejecucion::Aplicar).unwrap();
    assert!(!c.escrito && c.cascada.is_empty());
    // RECALL no recupera los hijos (como VFP).
    assert!(w.recuperar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    assert_eq!(banderas(&hijo), "*.**.");
}

#[test]
fn baja_en_cascada_respeta_los_bloqueos_de_los_hijos() {
    use madriguera::bloqueo::byte_registro;
    let (e, hijo) = entorno_cascada(&[], "NOMBRE");
    let docs = e.carpeta().join("docs.dbf");
    let mut w = e.abrir("docs");
    w.esperar_bloqueos(std::time::Duration::from_millis(50));
    let (antes_docs, antes_hijo) = (std::fs::read(&docs).unwrap(), std::fs::read(&hijo).unwrap());
    let otro = OtroUsuario::de(&hijo);
    otro.bloquear(byte_registro(4));
    bloqueado(w.borrar(1, None, Ejecucion::Aplicar), "registro 4 de hijo");
    assert_eq!(std::fs::read(&docs).unwrap(), antes_docs, "nada escrito");
    assert_eq!(std::fs::read(&hijo).unwrap(), antes_hijo, "nada escrito");
    otro.soltar(byte_registro(4));
    // Un bloqueo de un hijo que no se borra no estorba.
    otro.bloquear(byte_registro(2));
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    otro.soltar(byte_registro(2));
    assert!(otro.todo_libre());
    assert!(OtroUsuario::de(&docs).todo_libre());
}

#[test]
fn baja_en_cascada_que_no_se_puede_seguir() {
    // La hija tiene su propia cascada.
    let (e, _) = entorno_cascada(&[(16, b"__ri_delete_hijo()\0")], "NOMBRE");
    let m = sin_permiso(e.abrir("docs").borrar(1, None, Ejecucion::Aplicar));
    assert!(m.contains("hijo"), "{m}");
    // El tag de la hija no es el del código RI.
    let (e, _) = entorno_cascada(&[], "UPPER(NOMBRE)");
    let m = sin_permiso(e.abrir("docs").borrar(1, None, Ejecucion::Aplicar));
    assert!(m.contains("tag"), "{m}");
    // La hija no existe.
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc_con_codigo(&e.carpeta(), TRIGGERS_RI, &[], Some(&codigo_ri()), &[]);
    let w = e.abrir("docs");
    assert!(w.bloqueo_bajas().unwrap().contains("hijo"));
    assert!(w.bloqueo_recuperar().is_none());
}

#[test]
fn trigger_de_insert_bloquea_recall() {
    let e = Entorno::nuevo();
    tabla_en_dbc(&e.carpeta());
    dbc(&e.carpeta(), &[(14, b"alta()\0")], &[]);
    let mut w = e.abrir("docs");
    assert!(w.bloqueo_bajas().is_none());
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    let m = sin_permiso(w.recuperar(1, None, Ejecucion::Aplicar));
    assert!(m.contains("insert"), "{m}");
}

// ------------------------------------------------- cascada de update (fase 11)

/// `docs` con CDX (tag NOMBRE): ANA, LUIS y PEPE; en el DBC con los triggers
/// RI del asistente y la hija que construye `hija`.
fn entorno_update(hija: impl FnOnce(&Path) -> PathBuf) -> (Entorno, PathBuf, PathBuf) {
    let e = Entorno::nuevo();
    let dir = e.carpeta();
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 10, 0)
        .campo("IMPORTE", b'N', 8, 2);
    let mut tag = TagDef::nuevo("NOMBRE", "NOMBRE", 10, b' ');
    for (i, n) in ["ANA", "LUIS", "PEPE"].iter().enumerate() {
        t = t.registro(b' ', &[n.as_bytes(), b"    1.00"]);
        tag = tag.entrada(n.as_bytes(), i as u32 + 1);
    }
    t.flags = TABLA_DBC | TABLA_CDX;
    t.backlink = Some("datos.dbc".into());
    let docs = t.escribir(&dir, "docs.dbf");
    ConstructorCdx::nuevo(5).tag(tag).escribir(&dir, "docs.cdx");
    let h = hija(&dir);
    dbc_con_codigo(&dir, TRIGGERS_RI, &[], Some(&codigo_ri()), &[("hijo", &[])]);
    (e, docs, h)
}

/// `hijo.dbf` como [`tabla_hija`] pero con el tag compuesto
/// `NOMBRE+STR(LIN,3)`, como el de `sc0016`.
fn hija_compuesta(dir: &Path) -> PathBuf {
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 10, 0)
        .campo("LIN", b'N', 3, 0);
    let filas = [
        (b' ', "ANA", 1),
        (b' ', "LUIS", 1),
        (b'*', "ANA", 9),
        (b' ', "ANA", 2),
        (b' ', "LUIS", 2),
    ];
    for (b, n, l) in filas {
        t = t.registro(b, &[n.as_bytes(), format!("{l:>3}").as_bytes()]);
    }
    t.flags = TABLA_DBC | TABLA_CDX;
    t.backlink = Some("datos.dbc".into());
    let ruta = t.escribir(dir, "hijo.dbf");
    let mut claves: Vec<(String, u32)> = filas
        .iter()
        .enumerate()
        .map(|(i, (_, n, l))| (format!("{n:<10}{l:>3}"), i as u32 + 1))
        .collect();
    claves.sort();
    let mut tag = TagDef::nuevo("NOMLIN", "NOMBRE+STR(LIN,3)", 13, b' ');
    for (k, r) in claves {
        tag = tag.entrada(k.as_bytes(), r);
    }
    ConstructorCdx::nuevo(5).tag(tag).escribir(dir, "hijo.cdx");
    ruta
}

/// `hijo.dbf` sin índice.
fn hija_sin_indice(dir: &Path) -> PathBuf {
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 10, 0)
        .campo("LIN", b'N', 3, 0);
    for (b, n, l) in [
        (b' ', "ANA", "  1"),
        (b'*', "ANA", "  9"),
        (b' ', "ANA", "  2"),
    ] {
        t = t.registro(b, &[n.as_bytes(), l.as_bytes()]);
    }
    t.flags = TABLA_DBC;
    t.backlink = Some("datos.dbc".into());
    t.escribir(dir, "hijo.dbf")
}

fn nombres(ruta: &Path) -> Vec<String> {
    let t = Tabla::abrir(ruta).unwrap();
    (1..=t.len())
        .map(|n| match t.registro(n).unwrap().valor("NOMBRE") {
            Some(Valor::Texto(s)) => s.trim_end().to_string(),
            otro => format!("{otro:?}"),
        })
        .collect()
}

#[test]
fn cambio_de_clave_en_cascada() {
    let (e, docs, hijo) = entorno_update(|d| tabla_hija(d, "NOMBRE"));
    let mut w = e.abrir("docs");
    assert!(!w.campos_bloqueados().contains_key("NOMBRE"));
    let esperado = vec![
        madriguera::BajaEnCascada {
            tabla: "hijo".into(),
            numero: 1,
        },
        madriguera::BajaEnCascada {
            tabla: "hijo".into(),
            numero: 4,
        },
    ];
    let (antes_docs, antes_hijo) = (std::fs::read(&docs).unwrap(), std::fs::read(&hijo).unwrap());
    let c = w
        .cambiar(1, &[("NOMBRE", texto("EVA"))], None, Ejecucion::Simular)
        .unwrap();
    assert!(!c.escrito);
    assert_eq!(c.cascada, esperado);
    assert_eq!(std::fs::read(&docs).unwrap(), antes_docs);
    assert_eq!(std::fs::read(&hijo).unwrap(), antes_hijo);

    let c = w
        .cambiar(1, &[("NOMBRE", texto("EVA"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(c.escrito);
    assert_eq!(c.cascada, esperado);
    assert_eq!(
        c.informe("prueba.docs", "cambiar", true)["cascada"][1]["recno"],
        4
    );
    assert_eq!(nombres(&docs), ["EVA", "LUIS", "PEPE"]);
    // El hijo borrado (3) se queda con la clave vieja, como en VFP.
    assert_eq!(nombres(&hijo), ["EVA", "LUIS", "ANA", "EVA", "LUIS"]);
    assert!(indice_correcto(&Tabla::abrir(&docs).unwrap()));
    assert!(indice_correcto(&Tabla::abrir(&hijo).unwrap()));
    // El contador de cambios de los CDX, como VFP: dos en el padre y uno por
    // hijo (lección 29).
    let contador = |r: &Path| {
        let b = std::fs::read(r.with_extension("cdx")).unwrap();
        u32::from_be_bytes(b[8..12].try_into().unwrap())
    };
    assert_eq!((contador(&docs), contador(&hijo)), (2, 2));

    // Sin cambiar la clave, nada en cascada.
    let c = w
        .cambiar(
            1,
            &[("IMPORTE", numero("2")), ("NOMBRE", texto("EVA"))],
            None,
            Ejecucion::Aplicar,
        )
        .unwrap();
    assert!(c.escrito && c.cascada.is_empty());
    // Sin hijos: solo el registro.
    let c = w
        .cambiar(3, &[("NOMBRE", texto("RAUL"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(c.escrito && c.cascada.is_empty());
    assert!(indice_correcto(&Tabla::abrir(&docs).unwrap()));
}

#[test]
fn cascada_de_update_con_tag_compuesto_y_sin_indice() {
    let (e, _, hijo) = entorno_update(hija_compuesta);
    let c = e
        .abrir("docs")
        .cambiar(2, &[("NOMBRE", texto("ZOE"))], None, Ejecucion::Aplicar)
        .unwrap();
    let n: Vec<u32> = c.cascada.iter().map(|x| x.numero).collect();
    assert_eq!(n, [2, 5]);
    assert_eq!(nombres(&hijo), ["ANA", "ZOE", "ANA", "ANA", "ZOE"]);
    assert!(indice_correcto(&Tabla::abrir(&hijo).unwrap()));

    let (e, _, hijo) = entorno_update(hija_sin_indice);
    let c = e
        .abrir("docs")
        .cambiar(1, &[("NOMBRE", texto("EVA"))], None, Ejecucion::Aplicar)
        .unwrap();
    let n: Vec<u32> = c.cascada.iter().map(|x| x.numero).collect();
    assert_eq!(n, [1, 3]);
    assert_eq!(nombres(&hijo), ["EVA", "ANA", "EVA"]);
}

#[test]
fn cascada_de_update_todo_o_nada() {
    use madriguera::bloqueo::byte_registro;
    let (e, docs, hijo) = entorno_update(|d| tabla_hija(d, "NOMBRE"));
    let mut w = e.abrir("docs");
    w.esperar_bloqueos(std::time::Duration::from_millis(50));
    let (antes_docs, antes_hijo) = (std::fs::read(&docs).unwrap(), std::fs::read(&hijo).unwrap());
    let otro = OtroUsuario::de(&hijo);
    otro.bloquear(byte_registro(4));
    bloqueado(
        w.cambiar(1, &[("NOMBRE", texto("EVA"))], None, Ejecucion::Aplicar),
        "registro 4 de hijo",
    );
    assert_eq!(std::fs::read(&docs).unwrap(), antes_docs, "nada escrito");
    assert_eq!(std::fs::read(&hijo).unwrap(), antes_hijo, "nada escrito");
    otro.soltar(byte_registro(4));
    assert!(otro.todo_libre());

    // Un padre borrado cambia la clave sin propagarla, como VFP.
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    let antes_hijo = std::fs::read(&hijo).unwrap();
    let c = w
        .cambiar(1, &[("NOMBRE", texto("X"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(c.escrito && c.cascada.is_empty());
    assert_eq!(std::fs::read(&hijo).unwrap(), antes_hijo);
    assert_eq!(nombres(&docs)[0], "X");

    // La hija tiene su propio trigger de update (que el motor no sigue).
    let e = Entorno::nuevo();
    let dir = e.carpeta();
    tabla_en_dbc(&dir);
    tabla_hija(&dir, "NOMBRE");
    dbc_con_codigo(
        &dir,
        TRIGGERS_RI,
        &[],
        Some(&codigo_ri()),
        &[("hijo", &[(15, b"__ri_update_hijo()\0")])],
    );
    let m = sin_permiso(e.abrir("docs").cambiar(
        1,
        &[("NOMBRE", texto("X"))],
        None,
        Ejecucion::Aplicar,
    ));
    assert!(m.contains("hijo") && m.contains("no admite cambios"), "{m}");

    let (e2, _, _) = entorno_update(|d| tabla_hija(d, "NOMBRE"));
    let mut w = e2.abrir("docs");
    // Clave a NULL: pendiente (la tabla no tiene _NullFlags: valor no válido).
    assert!(w
        .cambiar(1, &[("NOMBRE", Valor::Nulo)], None, Ejecucion::Aplicar)
        .is_err());
}

// --- Producción: permisos por tabla y operación, auditoría obligatoria ---

/// Configuración con una sola fuente de producción sobre la carpeta de
/// pruebas del entorno, con `permisos` dados en TOML.
fn produccion(e: &Entorno, permisos: &str) -> Configuracion {
    let toml = format!(
        "[fuentes.prod]\nruta = \"prueba\"\nmodo = \"produccion\"\n\
         auditoria = \"auditoria.jsonl\"\n[fuentes.prod.permisos]\n{permisos}\n"
    );
    Configuracion::desde_toml(&toml, e.dir.path()).unwrap()
}

fn error_config(toml: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("a")).unwrap();
    std::fs::create_dir(dir.path().join("b")).unwrap();
    match Configuracion::desde_toml(toml, dir.path()) {
        Err(Error::Configuracion(m)) => m,
        otro => panic!("se esperaba un error de configuración: {otro:?}"),
    }
}

fn lineas_auditoria(e: &Entorno) -> Vec<serde_json::Value> {
    std::fs::read_to_string(e.dir.path().join("auditoria.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn produccion_exige_permisos_y_auditoria() {
    let m = error_config("[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\nauditoria = \"x\"\n");
    assert!(m.contains("no declara permisos"), "{m}");
    let m = error_config(
        "[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\n[fuentes.p.permisos]\nt = [\"agregar\"]\n",
    );
    assert!(m.contains("no declara auditoria"), "{m}");
    let m = error_config(
        "[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\nauditoria = \"x\"\n\
         [fuentes.p.permisos]\nt = []\n",
    );
    assert!(m.contains("no tiene operaciones"), "{m}");
    let m = error_config(
        "[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\nauditoria = \"x\"\n\
         [fuentes.p.permisos]\nt = [\"pack\"]\n",
    );
    assert!(m.contains("pack"), "{m}");
    let m = error_config(
        "[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\nauditoria = \"x\"\n\
         [fuentes.p.permisos]\nt = [\"agregar\"]\n'T.DBF' = [\"cambiar\"]\n",
    );
    assert!(m.contains("dos veces"), "{m}");
    let m = error_config("[fuentes.l]\nruta = \"a\"\n[fuentes.l.permisos]\nt = [\"agregar\"]\n");
    assert!(m.contains("es de lectura"), "{m}");
    // Una copia de pruebas no puede ser la carpeta de producción.
    let m = error_config(
        "[fuentes.p]\nruta = \"a\"\nmodo = \"produccion\"\nauditoria = \"x\"\n\
         [fuentes.p.permisos]\nt = [\"agregar\"]\n\
         [fuentes.o]\nruta = \"b\"\n\
         [fuentes.q]\nruta = \"a\"\nmodo = \"escritura\"\nprueba_de = \"o\"\n",
    );
    assert!(m.contains("misma carpeta que la de producción p"), "{m}");
}

#[test]
fn produccion_rechaza_tablas_fuera_de_los_permisos() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let antes = std::fs::read(&ruta).unwrap();
    let cfg = produccion(&e, "otra = [\"agregar\"]");
    match cfg.abrir_escritura("prod.docs") {
        Err(Error::EscrituraNoPermitida { motivo, .. }) => {
            assert!(motivo.contains("no está en los permisos"), "{motivo}")
        }
        otro => panic!("{otro:?}"),
    }
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
    assert!(lineas_auditoria(&e).is_empty());
}

#[test]
fn produccion_solo_las_operaciones_permitidas_y_todo_se_anota() {
    let e = Entorno::nuevo();
    let ruta = tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    // Nombre de tabla sin distinguir mayúsculas ni extensión.
    let cfg = produccion(&e, "'DOCS.DBF' = [\"agregar\", \"cambiar\"]");
    let mut w = cfg.abrir_escritura("prod.docs").unwrap();
    assert_eq!(
        w.audita(),
        Some(e.dir.path().join("auditoria.jsonl").as_path())
    );
    assert!(w.bloqueo_altas().is_none() && w.bloqueo_cambios().is_none());
    let antes = std::fs::read(&ruta).unwrap();
    for m in [
        sin_permiso(w.borrar(1, None, Ejecucion::Aplicar)),
        sin_permiso(w.recuperar(3, None, Ejecucion::Aplicar)),
    ] {
        assert!(m.contains("la fuente prod no permite"), "{m}");
    }
    assert_eq!(std::fs::read(&ruta).unwrap(), antes);
    let escribible = w.escribible();
    assert!(escribible["bajas"]["no"]
        .as_str()
        .unwrap()
        .contains("permisos"));

    // Simular no escribe ni anota.
    w.cambiar(1, &[("IMPORTE", numero("7"))], None, Ejecucion::Simular)
        .unwrap();
    assert!(lineas_auditoria(&e).is_empty());

    w.identificar_cliente("devoluciones");
    w.cambiar(1, &[("IMPORTE", numero("7"))], None, Ejecucion::Aplicar)
        .unwrap();
    let alta = w
        .agregar(&[("NUM_DOC", texto("D00006"))], Ejecucion::Aplicar)
        .unwrap();
    // Sin cambios: no se escribe ni se anota.
    let c = w
        .cambiar(1, &[("IMPORTE", numero("7"))], None, Ejecucion::Aplicar)
        .unwrap();
    assert!(!c.escrito);

    let l = lineas_auditoria(&e);
    assert_eq!(l.len(), 2, "{l:?}");
    assert_eq!(l[0]["tabla"], "prod.docs");
    assert_eq!(l[0]["operacion"], "cambiar");
    assert_eq!(l[0]["cliente"], "devoluciones");
    assert_eq!(l[0]["cambios"]["IMPORTE"]["despues"], "7");
    assert_eq!(l[1]["operacion"], "agregar");
    assert_eq!(l[1]["recno"], alta.numero);
}

#[test]
fn produccion_sin_altas_ni_cambios() {
    let e = Entorno::nuevo();
    tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let cfg = produccion(&e, "docs = [\"borrar\"]");
    let mut w = cfg.abrir_escritura("prod.docs").unwrap();
    sin_permiso_alta(w.agregar(&[("NUM_DOC", texto("D00009"))], Ejecucion::Aplicar));
    sin_permiso(w.cambiar(1, &[("IMPORTE", numero("1"))], None, Ejecucion::Aplicar));
    assert!(w.borrar(1, None, Ejecucion::Aplicar).unwrap().escrito);
    assert_eq!(lineas_auditoria(&e)[0]["operacion"], "borrar");
}

#[test]
fn produccion_no_sigue_cascadas_hacia_tablas_sin_permiso() {
    let (e, hijo) = entorno_cascada(&[], "NOMBRE");
    let antes = std::fs::read(&hijo).unwrap();
    let cfg = produccion(&e, "docs = [\"borrar\"]");
    let mut w = cfg.abrir_escritura("prod.docs").unwrap();
    let m = sin_permiso(w.borrar(1, None, Ejecucion::Aplicar));
    assert!(m.contains("daría de baja en cascada en hijo"), "{m}");
    assert_eq!(std::fs::read(&hijo).unwrap(), antes);

    // Con el permiso en la hija, la cascada se sigue.
    let cfg = produccion(&e, "docs = [\"borrar\"]\nhijo = [\"borrar\"]");
    let mut w = cfg.abrir_escritura("prod.docs").unwrap();
    let c = w.borrar(1, None, Ejecucion::Aplicar).unwrap();
    assert_eq!(c.cascada.len(), 2);
    assert_eq!(lineas_auditoria(&e)[0]["cascada"][1]["recno"], 4);
}

#[test]
fn produccion_bloquea_la_clave_si_la_cascada_de_update_no_tiene_permiso() {
    let (e, _docs, _hijo) = entorno_update(|d| tabla_hija(d, "NOMBRE"));
    let cfg = produccion(&e, "docs = [\"cambiar\"]");
    let mut w = cfg.abrir_escritura("prod.docs").unwrap();
    let m = w
        .campos_bloqueados()
        .get("NOMBRE")
        .cloned()
        .unwrap_or_default();
    assert!(m.contains("propagaría el cambio a hijo"), "{m}");
    assert!(!w.campos_bloqueados().contains_key("IMPORTE"));
    assert!(w
        .cambiar(1, &[("NOMBRE", texto("EVA"))], None, Ejecucion::Aplicar)
        .is_err());
    assert!(
        w.cambiar(1, &[("IMPORTE", numero("3"))], None, Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );

    let cfg = produccion(&e, "docs = [\"cambiar\"]\nhijo = [\"cambiar\"]");
    let w = cfg.abrir_escritura("prod.docs").unwrap();
    assert!(!w.campos_bloqueados().contains_key("NOMBRE"));
}

#[test]
fn copia_de_pruebas_con_permisos_se_limita_igual() {
    let e = Entorno::nuevo();
    tabla_con_indice(&e.carpeta(), vec![tag_doc()]);
    let toml = "[fuentes.prod]\nruta = \"prod\"\n\
                [fuentes.prueba]\nruta = \"prueba\"\nmodo = \"escritura\"\nprueba_de = \"prod\"\n\
                [fuentes.prueba.permisos]\ndocs = [\"agregar\"]\n";
    let cfg = Configuracion::desde_toml(toml, e.dir.path()).unwrap();
    let mut w = cfg.abrir_escritura("prueba.docs").unwrap();
    assert!(w.audita().is_none());
    sin_permiso(w.cambiar(1, &[("IMPORTE", numero("1"))], None, Ejecucion::Aplicar));
    assert!(
        w.agregar(&[("NUM_DOC", texto("D00007"))], Ejecucion::Aplicar)
            .unwrap()
            .escrito
    );
    // Sin permisos, una copia de pruebas escribe todo, como antes.
    assert!(e.abrir("docs").bloqueo_cambios().is_none());
}
