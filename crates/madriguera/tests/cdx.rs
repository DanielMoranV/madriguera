mod comun;

use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::NaiveDate;
use comun::cdx::{ConstructorCdx, TagDef};
use comun::ConstructorDbf;
use madriguera::cdx::clave::{clave_fecha, doble_ordenable};
use madriguera::dbf::TABLA_CDX;
use madriguera::{Codepage, Criterio, Error, ModoBusqueda, Sobre, Tabla, Valor, Via};
use rust_decimal::Decimal;

/// Vuelca CDX sintéticos para contrastarlos con otro lector (el Python del
/// proyecto de origen). Uso:
/// `MADRIGUERA_VOLCADO=/ruta cargo test --test cdx volcado -- --ignored`
#[test]
#[ignore]
fn volcado() {
    let dir = PathBuf::from(std::env::var("MADRIGUERA_VOLCADO").unwrap());
    let tags = tags_correctos();
    let mut c = ConstructorCdx::nuevo(5);
    for t in tags {
        c = c.tag(t);
    }
    c.escribir(&dir, "docs.cdx");
    tabla(&dir);
}

const NOMBRES: [&str; 8] = [
    "ana", "Anabel", "andrés", "Beatriz", "bea", "Carlos", "carla", "ANA",
];

fn cp1252(s: &str) -> Vec<u8> {
    Codepage::Windows1252.codificar(s).unwrap()
}

fn fecha(i: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Duration::days(i as i64)
}

/// Tabla de pruebas: 60 registros con documento repetido de 4 en 4, importe
/// (con negativos), fecha y nombre. El 7 está borrado.
fn tabla(dir: &Path) -> PathBuf {
    let mut t = ConstructorDbf::vfp()
        .campo("NUM_DOC", b'C', 10, 0)
        .campo("IMPORTE", b'N', 10, 2)
        .campo("FECHA", b'D', 8, 0)
        .campo("NOMBRE", b'C', 12, 0);
    t.flags = TABLA_CDX;
    for i in 0..60u32 {
        let doc = format!("{:010}", 1000 + i / 4);
        let importe = format!("{:>10.2}", (i as f64 - 20.0) * 1.5);
        let f = fecha(i).format("%Y%m%d").to_string();
        let nombre = cp1252(NOMBRES[i as usize % 8]);
        let bandera = if i == 6 { b'*' } else { b' ' };
        t = t.registro(
            bandera,
            &[doc.as_bytes(), importe.as_bytes(), f.as_bytes(), &nombre],
        );
    }
    t.escribir(dir, "docs.dbf")
}

/// Tags con las claves calculadas a mano a partir de los mismos datos.
fn tags_correctos() -> Vec<TagDef> {
    let mut doc = TagDef::nuevo("NUM_DOC", "NUM_DOC", 10, b' ');
    let mut imp = TagDef::nuevo("IMPORTE", "importe", 8, 0);
    let mut fec = TagDef::nuevo("FECHA", "FECHA", 8, 0);
    let mut nom = TagDef::nuevo("NOMBRE", "UPPER(NOMBRE)", 12, b' ');
    let mut desc = TagDef::nuevo("DOC_DESC", "NUM_DOC", 10, b' ');
    desc.descendente = true;
    for i in 0..60u32 {
        let r = i + 1;
        let d = format!("{:010}", 1000 + i / 4);
        doc = doc.entrada(d.as_bytes(), r);
        desc = desc.entrada(d.as_bytes(), r);
        imp = imp.entrada(&doble_ordenable((i as f64 - 20.0) * 1.5), r);
        fec = fec.entrada(&clave_fecha(Some(fecha(i))), r);
        nom = nom.entrada(&cp1252(&NOMBRES[i as usize % 8].to_uppercase()), r);
    }
    vec![doc, imp, fec, nom, desc]
}

fn preparar_con(tags: Vec<TagDef>) -> (tempfile::TempDir, Tabla) {
    let dir = tempfile::tempdir().unwrap();
    let ruta = tabla(dir.path());
    let mut c = ConstructorCdx::nuevo(5);
    for t in tags {
        c = c.tag(t);
    }
    c.escribir(dir.path(), "docs.cdx");
    let t = Tabla::abrir(&ruta).unwrap();
    (dir, t)
}

fn preparar() -> (tempfile::TempDir, Tabla) {
    preparar_con(tags_correctos())
}

fn numeros(b: &madriguera::Busqueda) -> Vec<u32> {
    b.registros.iter().map(|r| r.numero).collect()
}

fn texto(s: &str) -> Valor {
    Valor::Texto(s.into())
}

fn igual(
    t: &Tabla,
    campo: &str,
    valor: &str,
    modo: ModoBusqueda,
) -> Result<madriguera::Busqueda, Error> {
    t.buscar(Sobre::Campo(campo), &Criterio::Igual(texto(valor)), modo)
}

#[test]
fn directorio_de_tags() {
    let mut tags = tags_correctos();
    let mut filtrado = TagDef::nuevo("ACTIVOS", "NUM_DOC", 10, b' ');
    filtrado.opciones |= 0x08;
    filtrado.filtro = Some("!DELETED()".into());
    let mut unico = TagDef::nuevo("UNICO", "NUM_DOC", 10, b' ');
    unico.opciones |= 0x01;
    tags.push(filtrado);
    tags.push(unico);
    let (_d, t) = preparar_con(tags);
    let indice = t.indice().unwrap().unwrap();
    let mut nombres: Vec<&str> = indice.tags().iter().map(|t| t.nombre()).collect();
    nombres.sort();
    assert_eq!(
        nombres,
        ["ACTIVOS", "DOC_DESC", "FECHA", "IMPORTE", "NOMBRE", "NUM_DOC", "UNICO"]
    );
    let activos = indice.tag("activos").unwrap();
    assert_eq!(activos.tag.filtro.as_deref(), Some("!DELETED()"));
    assert_eq!(activos.tag.expresion, "NUM_DOC");
    // FOR y UNIQUE: se pueden pedir por nombre, pero no por campo.
    assert!(activos.utilizable().is_ok() && activos.uso_automatico().is_err());
    assert!(indice.tag("UNICO").unwrap().tag.es_unico());
    assert!(indice.tag("UNICO").unwrap().uso_automatico().is_err());
    assert!(indice.tag("DOC_DESC").unwrap().tag.descendente);
    assert!(indice.tag("NOMBRE").unwrap().utilizable().is_ok());
    assert_eq!(indice.tag("IMPORTE").unwrap().tag.relleno, 0);
    assert_eq!(indice.tag("NUM_DOC").unwrap().tag.relleno, b' ');
    // El tag por campo prefiere el ascendente sin filtro.
    assert_eq!(
        indice.tag_para_campo(&t, "num_doc").unwrap().nombre(),
        "NUM_DOC"
    );
}

#[test]
fn igualdad_con_duplicados_entre_hojas() {
    let (_d, t) = preparar();
    for (doc, esperado) in [
        ("0000001000", vec![1, 2, 3, 4]),
        ("0000001001", vec![5, 6, 7, 8]),
        ("0000001014", vec![57, 58, 59, 60]),
        ("0000000999", vec![]),
        ("0000001015", vec![]),
        ("00000010", vec![]),
    ] {
        let b = igual(&t, "num_doc", doc, ModoBusqueda::Verificar).unwrap();
        assert_eq!(numeros(&b), esperado, "{doc}");
        assert_eq!(
            b.via,
            Via::Verificada {
                tag: "NUM_DOC".into()
            }
        );
    }
    // El borrado aparece, marcado: VFP indexa también los borrados.
    let b = igual(&t, "NUM_DOC", "0000001001", ModoBusqueda::Indice).unwrap();
    assert!(b.registros.iter().find(|r| r.numero == 7).unwrap().borrado);
    assert_eq!(
        b.via,
        Via::Indice {
            tag: "NUM_DOC".into()
        }
    );
}

#[test]
fn texto_mas_largo_que_la_clave_no_encuentra_nada() {
    let (_d, t) = preparar();
    let b = igual(&t, "NUM_DOC", "00000010000", ModoBusqueda::Verificar).unwrap();
    assert!(b.registros.is_empty());
}

#[test]
fn rangos_numericos_y_de_fecha() {
    let (_d, t) = preparar();
    // importe = (i - 20) * 1.5; entre -3 y 3: i = 18..=22
    let b = t
        .buscar(
            Sobre::Campo("IMPORTE"),
            &Criterio::Rango {
                desde: Some(Valor::Numero(Decimal::from_str("-3").unwrap())),
                hasta: Some(Valor::Numero(Decimal::from(3))),
            },
            ModoBusqueda::Verificar,
        )
        .unwrap();
    assert_eq!(numeros(&b), [19, 20, 21, 22, 23]);

    let b = t
        .buscar(
            Sobre::Campo("IMPORTE"),
            &Criterio::Rango {
                desde: None,
                hasta: Some(Valor::Entero(-27)),
            },
            ModoBusqueda::Verificar,
        )
        .unwrap();
    assert_eq!(numeros(&b), [1, 2, 3]);

    let f = |d: u32| Valor::Fecha(NaiveDate::from_ymd_opt(2026, 2, d).unwrap());
    let b = t
        .buscar(
            Sobre::Campo("fecha"),
            &Criterio::Rango {
                desde: Some(f(1)),
                hasta: Some(f(3)),
            },
            ModoBusqueda::Verificar,
        )
        .unwrap();
    assert_eq!(numeros(&b), [32, 33, 34]);
    let b = t
        .buscar(
            Sobre::Campo("FECHA"),
            &Criterio::Igual(f(28)),
            ModoBusqueda::Verificar,
        )
        .unwrap();
    assert_eq!(numeros(&b), [59]);
}

#[test]
fn prefijo_y_tag_con_expresion() {
    let (_d, t) = preparar();
    // UPPER(NOMBRE): "ANA", "ANABEL", "ANDRÉS" empiezan por "AN".
    let b = t
        .buscar(
            Sobre::Tag("nombre"),
            &Criterio::Prefijo("AN".into()),
            ModoBusqueda::Verificar,
        )
        .unwrap();
    let mut n = numeros(&b);
    n.sort();
    let esperado: Vec<u32> = (0..60u32)
        .filter(|i| [0, 1, 2, 7].contains(&(i % 8)))
        .map(|i| i + 1)
        .collect();
    assert_eq!(n, esperado);

    // Igualdad sobre la expresión con acento (cp1252).
    let b = t
        .buscar(
            Sobre::Tag("NOMBRE"),
            &Criterio::Igual(texto("ANDRÉS")),
            ModoBusqueda::Verificar,
        )
        .unwrap();
    assert_eq!(numeros(&b), [3, 11, 19, 27, 35, 43, 51, 59]);
}

#[test]
fn tag_descendente() {
    let (_d, t) = preparar();
    let indice = t.indice().unwrap().unwrap();
    let desc = indice.tag("DOC_DESC").unwrap();
    let r = indice
        .buscar(
            &t,
            desc,
            &Criterio::Rango {
                desde: Some(texto("0000001002")),
                hasta: Some(texto("0000001004")),
            },
        )
        .unwrap();
    // De mayor a menor clave y, con la misma clave, de mayor a menor
    // registro: VFP lee al revés el árbol ascendente (lección 30).
    assert_eq!(r, [20, 19, 18, 17, 16, 15, 14, 13, 12, 11, 10, 9]);
    let r = indice
        .buscar(&t, desc, &Criterio::Igual(texto("0000001000")))
        .unwrap();
    assert_eq!(r, [4, 3, 2, 1]);
}

#[test]
fn sin_indice_recorre_la_tabla() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = tabla(dir.path());
    let t = Tabla::abrir(&ruta).unwrap();
    let b = igual(&t, "NUM_DOC", "0000001002", ModoBusqueda::Auto).unwrap();
    assert_eq!(numeros(&b), [9, 10, 11, 12]);
    assert!(matches!(b.via, Via::Recorrido { .. }));
    let e = igual(&t, "NUM_DOC", "x", ModoBusqueda::Indice).unwrap_err();
    assert!(matches!(e, Error::BusquedaInvalida(_)), "{e}");
}

#[test]
fn indice_que_apunta_a_otro_registro() {
    let mut tags = tags_correctos();
    // El índice dice que el documento 1000 está en el registro 9.
    tags[0].entradas[0].1 = 9;
    let (_d, t) = preparar_con(tags);
    let e = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Indice).unwrap_err();
    assert!(matches!(e, Error::IndiceInconsistente { .. }), "{e}");

    // En modo automático se recurre al recorrido y el resultado es correcto.
    let b = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Auto).unwrap();
    assert_eq!(numeros(&b), [1, 2, 3, 4]);
    match b.via {
        Via::Recorrido { motivo } => assert!(motivo.contains("clave en el índice"), "{motivo}"),
        otro => panic!("{otro:?}"),
    }
}

#[test]
fn indice_al_que_le_falta_una_entrada() {
    let mut tags = tags_correctos();
    tags[0].entradas.remove(2); // registro 3
    let (_d, t) = preparar_con(tags);
    // El índice por sí solo no puede detectarlo...
    let b = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Indice).unwrap();
    assert_eq!(numeros(&b), [1, 2, 4]);
    // ...pero el modo verificar sí.
    let e = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Verificar).unwrap_err();
    assert!(e.to_string().contains("1 solo en el recorrido"), "{e}");
    // Y la validación completa también.
    let indice = t.indice().unwrap().unwrap();
    let informe = indice
        .validar(&t, indice.tag("NUM_DOC").unwrap(), 10)
        .unwrap();
    assert!(!informe.correcto());
    assert_eq!(informe.registros_ausentes, 1);
    assert_eq!(informe.ejemplos_ausentes, [3]);
}

#[test]
fn validacion_de_tags_correctos() {
    let (_d, t) = preparar();
    let indice = t.indice().unwrap().unwrap();
    for tag in indice.tags() {
        let informe = indice.validar(&t, tag, 5).unwrap();
        assert!(informe.correcto(), "{}: {informe:?}", tag.nombre());
        assert_eq!(informe.entradas, 60);
        assert_eq!(informe.correctas, 60);
    }
}

#[test]
fn validacion_detecta_claves_alteradas() {
    let mut tags = tags_correctos();
    // Clave de importe con la codificación equivocada (little-endian).
    let r = tags[1].entradas[10].1;
    tags[1].entradas[10].0 = (-5.0f64).to_le_bytes().to_vec();
    let (_d, t) = preparar_con(tags);
    let indice = t.indice().unwrap().unwrap();
    let informe = indice
        .validar(&t, indice.tag("IMPORTE").unwrap(), 5)
        .unwrap();
    assert_eq!(informe.discrepancias, 1, "{informe:?}");
    assert_eq!(informe.detalle[0].registro, r);
    assert_eq!(informe.correctas, 59);
    assert!(!informe.correcto());
}

#[test]
fn expresion_no_soportada() {
    let mut tags = tags_correctos();
    tags.push(TagDef::nuevo("RARO", "MIFUNCION(NUM_DOC)", 10, b' '));
    let (_d, t) = preparar_con(tags);
    let indice = t.indice().unwrap().unwrap();
    let raro = indice.tag("RARO").unwrap();
    assert!(raro.utilizable().unwrap_err().contains("MIFUNCION"));
    let informe = indice.validar(&t, raro, 5).unwrap();
    assert!(informe.no_validable.is_some());
    let e = t
        .buscar(
            Sobre::Tag("RARO"),
            &Criterio::Igual(texto("x")),
            ModoBusqueda::Auto,
        )
        .unwrap_err();
    assert!(matches!(e, Error::BusquedaInvalida(_)), "{e}");
}

/// Offset de la primera hoja del primer tag: directorio (1024) + cabecera
/// del tag (1024).
const PRIMERA_HOJA: usize = 2048;

#[test]
fn pagina_danada() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = tabla(dir.path());
    let mut bytes = ConstructorCdx::nuevo(5)
        .tag(tags_correctos().remove(0))
        .bytes();
    // Ancho de entrada 0 con claves declaradas.
    bytes[PRIMERA_HOJA + 23] = 0;
    std::fs::write(dir.path().join("docs.cdx"), bytes).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let e = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Indice).unwrap_err();
    assert!(matches!(e, Error::IndiceInvalido { .. }), "{e}");
    let b = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Auto).unwrap();
    assert_eq!(numeros(&b), [1, 2, 3, 4]);
}

#[test]
fn ciclo_en_hojas_hermanas_no_cuelga() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = tabla(dir.path());
    let mut bytes = ConstructorCdx::nuevo(5)
        .tag(tags_correctos().remove(0))
        .bytes();
    // La segunda hoja apunta a la primera como hermana derecha.
    let segunda = PRIMERA_HOJA + 512;
    bytes[segunda + 8..segunda + 12].copy_from_slice(&(PRIMERA_HOJA as u32).to_le_bytes());
    std::fs::write(dir.path().join("docs.cdx"), bytes).unwrap();
    let t = Tabla::abrir(&ruta).unwrap();
    let indice = t.indice().unwrap().unwrap();
    let r = indice.validar(&t, indice.tag("NUM_DOC").unwrap(), 1);
    assert!(matches!(r, Err(Error::IndiceInvalido { .. })), "{r:?}");
}

#[test]
fn tipo_incompatible() {
    let (_d, t) = preparar();
    let e = t
        .buscar(
            Sobre::Campo("IMPORTE"),
            &Criterio::Igual(texto("10")),
            ModoBusqueda::Auto,
        )
        .unwrap_err();
    assert!(matches!(e, Error::BusquedaInvalida(_)), "{e}");
    let e = t
        .buscar(
            Sobre::Campo("IMPORTE"),
            &Criterio::Prefijo("1".into()),
            ModoBusqueda::Auto,
        )
        .unwrap_err();
    assert!(matches!(e, Error::BusquedaInvalida(_)), "{e}");
}

#[test]
fn cambio_del_indice_entre_consultas() {
    let (d, t) = preparar();
    let b = igual(&t, "NUM_DOC", "0000001000", ModoBusqueda::Indice).unwrap();
    assert_eq!(numeros(&b), [1, 2, 3, 4]);
    // Se reescribe el CDX con otro tamaño de página: se debe releer.
    let mut c = ConstructorCdx::nuevo(7);
    for tag in tags_correctos() {
        c = c.tag(tag);
    }
    c.escribir(d.path(), "docs.cdx");
    let b = igual(&t, "NUM_DOC", "0000001003", ModoBusqueda::Verificar).unwrap();
    assert_eq!(numeros(&b), [13, 14, 15, 16]);
}

/// Los resultados por índice y por recorrido coinciden para muchos criterios.
#[test]
fn indice_y_recorrido_coinciden() {
    let (_d, t) = preparar();
    for i in (-35..=60).step_by(5) {
        for j in [i, i + 7, i + 40] {
            let c = Criterio::Rango {
                desde: Some(Valor::Entero(i)),
                hasta: Some(Valor::Entero(j)),
            };
            let a = t
                .buscar(Sobre::Campo("IMPORTE"), &c, ModoBusqueda::Verificar)
                .unwrap();
            let b = t
                .buscar(Sobre::Campo("IMPORTE"), &c, ModoBusqueda::Recorrido)
                .unwrap();
            let mut na = numeros(&a);
            na.sort();
            assert_eq!(na, numeros(&b), "{i}..{j}");
        }
    }
}

#[test]
fn varias_claves_a_la_vez() {
    let (_d, t) = preparar();
    let lista = Criterio::EnLista(vec![
        texto("0000001010"),
        texto("0000001001"),
        texto("0000001001"),
        texto("no existe"),
        texto("demasiado larga para la clave"),
    ]);
    let por_indice = t
        .buscar(Sobre::Campo("NUM_DOC"), &lista, ModoBusqueda::Auto)
        .unwrap();
    assert_eq!(
        por_indice.via,
        Via::Indice {
            tag: "NUM_DOC".into()
        }
    );
    // Orden del índice; el 7 (borrado) se devuelve marcado.
    assert_eq!(numeros(&por_indice), vec![5, 6, 7, 8, 41, 42, 43, 44]);
    let recorrido = t
        .buscar(Sobre::Campo("NUM_DOC"), &lista, ModoBusqueda::Recorrido)
        .unwrap();
    assert_eq!(numeros(&recorrido), numeros(&por_indice));
    assert!(matches!(recorrido.via, Via::Recorrido { .. }));
    t.buscar(Sobre::Campo("NUM_DOC"), &lista, ModoBusqueda::Verificar)
        .unwrap();

    // Numérica, sobre otra clave.
    let importes = Criterio::EnLista(vec![
        Valor::Numero(Decimal::from_str("-30").unwrap()),
        Valor::Numero(Decimal::from_str("0").unwrap()),
    ]);
    let b = t
        .buscar(Sobre::Campo("IMPORTE"), &importes, ModoBusqueda::Verificar)
        .unwrap();
    assert_eq!(numeros(&b), vec![1, 21]);

    // Lista vacía o sin valores posibles: nada, sin error.
    for vacia in [vec![], vec![texto("demasiado larga para la clave")]] {
        let b = t
            .buscar(
                Sobre::Campo("NUM_DOC"),
                &Criterio::EnLista(vacia),
                ModoBusqueda::Auto,
            )
            .unwrap();
        assert!(b.registros.is_empty());
    }
}
