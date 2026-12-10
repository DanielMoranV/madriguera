mod comun;

use chrono::{Datelike, NaiveDate};
use comun::{fecha_hora, ConstructorDbf, ConstructorFpt};
use madriguera::dbf::{
    ConteoRegistros, Recorte, CAMPO_BINARIO, CAMPO_NULO, CAMPO_SISTEMA, TABLA_MEMO,
};
use madriguera::{Codepage, Error, OpcionesApertura, Tabla, Valor};
use rust_decimal::Decimal;
use std::str::FromStr;

fn juliano(f: NaiveDate) -> i32 {
    f.num_days_from_ce() + 1_721_425
}

fn dec(s: &str) -> Valor {
    Valor::Numero(Decimal::from_str(s).unwrap())
}

#[test]
fn tipos_basicos_vfp() {
    let dir = tempfile::tempdir().unwrap();
    let mut fpt = ConstructorFpt::nuevo(64);
    // "Observación: ñandú" en cp1252.
    let texto_1252: Vec<u8> = b"Observaci\xF3n: \xF1and\xFA".to_vec();
    let bloque = fpt.agregar(1, &texto_1252);
    fpt.escribir(dir.path(), "pacientes.fpt");

    let fecha = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
    let mut t = ConstructorDbf::vfp()
        .campo("NOMBRE", b'C', 20, 0)
        .campo("SALDO", b'N', 10, 2)
        .campo("ID", b'I', 4, 0)
        .campo("NACIO", b'D', 8, 0)
        .campo("CREADO", b'T', 8, 0)
        .campo("ACTIVO", b'L', 1, 0)
        .campo("PRECIO", b'Y', 8, 0)
        .campo("FACTOR", b'B', 8, 2)
        .campo("NOTAS", b'M', 4, 0);
    t.flags = TABLA_MEMO;
    let t = t.registro(
        b' ',
        &[
            b"Pe\xF1a",
            b"   -123.45",
            &42i32.to_le_bytes(),
            b"19850317",
            &fecha_hora(juliano(fecha), (13 * 3600 + 5 * 60 + 7) * 1000 + 250),
            b"T",
            &(1_234_567i64).to_le_bytes(),
            &2.5f64.to_le_bytes(),
            &bloque.to_le_bytes(),
        ],
    );
    let ruta = t.escribir(dir.path(), "pacientes.dbf");

    let tabla = Tabla::abrir(&ruta).unwrap();
    assert_eq!(tabla.len(), 1);
    assert_eq!(tabla.codepage(), Codepage::Windows1252);
    assert!(tabla.diagnostico().consistente());
    assert!(tabla.diagnostico().termina_con_eof);
    assert!(
        tabla.diagnostico().anomalias.is_empty(),
        "{:?}",
        tabla.diagnostico().anomalias
    );

    let r = tabla.registro(1).unwrap();
    assert!(!r.borrado);
    assert_eq!(r.valor("nombre"), Some(&Valor::Texto("Peña".into())));
    assert_eq!(r.valor("SALDO"), Some(&dec("-123.45")));
    assert_eq!(r.valor("ID"), Some(&Valor::Entero(42)));
    assert_eq!(
        r.valor("NACIO"),
        Some(&Valor::Fecha(NaiveDate::from_ymd_opt(1985, 3, 17).unwrap()))
    );
    assert_eq!(
        r.valor("CREADO"),
        Some(&Valor::FechaHora(
            fecha.and_hms_milli_opt(13, 5, 7, 250).unwrap()
        ))
    );
    assert_eq!(r.valor("ACTIVO"), Some(&Valor::Logico(true)));
    assert_eq!(
        r.valor("PRECIO"),
        Some(&Valor::Moneda(Decimal::from_str("123.4567").unwrap()))
    );
    assert_eq!(r.valor("FACTOR"), Some(&Valor::Doble(2.5)));
    assert_eq!(
        r.valor("NOTAS"),
        Some(&Valor::Texto("Observación: ñandú".into()))
    );
}

#[test]
fn campos_en_blanco_son_vacios() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = ConstructorDbf::vfp()
        .campo("N", b'N', 6, 0)
        .campo("D", b'D', 8, 0)
        .campo("T", b'T', 8, 0)
        .campo("L", b'L', 1, 0)
        .campo("M", b'M', 4, 0);
    t.flags = TABLA_MEMO;
    let t = t.registro(b' ', &[b"", b"", &[0u8; 8], b"?", &[0u8; 4]]);
    let ruta = t.escribir(dir.path(), "vacios.dbf");
    ConstructorFpt::nuevo(64).escribir(dir.path(), "vacios.fpt");

    let r = Tabla::abrir(&ruta).unwrap().registro(1).unwrap();
    for v in &r.valores {
        assert_eq!(v, &Valor::Vacio);
    }
}

#[test]
fn registros_borrados() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = ConstructorDbf::vfp()
        .campo("X", b'C', 3, 0)
        .registro(b' ', &[b"a"])
        .registro(b'*', &[b"b"])
        .registro(b' ', &[b"c"])
        .escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    assert_eq!(tabla.len(), 3);
    assert!(tabla.registro(2).unwrap().borrado);
    let activos: Vec<u32> = tabla
        .recorrer()
        .sin_borrados()
        .map(|r| r.unwrap().numero)
        .collect();
    assert_eq!(activos, vec![1, 3]);
    assert_eq!(tabla.recorrer().count(), 3);
}

/// Caso real: una tabla de producción con un 0x1A intermedio y la cabecera
/// desactualizada. Los registros posteriores son válidos.
#[test]
fn eof_intermedio_y_cabecera_desactualizada() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = ConstructorDbf::vfp()
        .campo("X", b'C', 3, 0)
        .registro(b' ', &[b"a"])
        .registro(0x1A, &[b"b"])
        .registro(b' ', &[b"c"])
        .registro(b'*', &[b"d"]);
    t.registros_cabecera = Some(1);
    let ruta = t.escribir(dir.path(), "t.dbf");

    let tabla = Tabla::abrir(&ruta).unwrap();
    let d = tabla.diagnostico();
    assert_eq!(d.registros_cabecera, 1);
    assert_eq!(d.registros_fisicos, 4);
    assert!(!d.consistente());
    assert!(d.anomalias.iter().any(|a| a.contains("después de los 1")));

    let r = tabla.registro(2).unwrap();
    assert_eq!(r.bandera, 0x1A);
    assert!(!r.borrado);
    assert_eq!(r.valor("X"), Some(&Valor::Texto("b".into())));
    assert_eq!(tabla.recorrer().sin_borrados().count(), 3);

    // Con el conteo de la cabecera solo se ve el primero (lo que hace dbfread).
    let opciones = OpcionesApertura {
        conteo: ConteoRegistros::Cabecera,
        ..Default::default()
    };
    let tabla = Tabla::abrir_con(&ruta, opciones).unwrap();
    assert_eq!(tabla.len(), 1);
}

#[test]
fn datos_corruptos_no_detienen_la_lectura() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = ConstructorDbf::vfp()
        .campo("F", b'D', 8, 0)
        .campo("N", b'N', 5, 0)
        .campo("L", b'L', 1, 0)
        .campo("C", b'C', 2, 0)
        .registro(b' ', &[b"20261340", b"*****", b"x", b"ok"])
        .registro(b' ', &[b"22200108", b"12a", b"F", b"ok"])
        .escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();

    let r = tabla.registro(1).unwrap();
    match r.valor("F").unwrap() {
        Valor::Invalido { bruto, .. } => assert_eq!(bruto, b"20261340"),
        otro => panic!("esperaba inválido: {otro:?}"),
    }
    assert!(matches!(r.valor("N"), Some(Valor::Invalido { .. })));
    assert!(matches!(r.valor("L"), Some(Valor::Invalido { .. })));
    assert_eq!(r.valor("C"), Some(&Valor::Texto("ok".into())));

    // 2220-01-08 es una fecha válida para el formato. Que sea absurda para el
    // negocio lo decide quien consume los datos, no el motor.
    let r = tabla.registro(2).unwrap();
    assert_eq!(
        r.valor("F"),
        Some(&Valor::Fecha(NaiveDate::from_ymd_opt(2220, 1, 8).unwrap()))
    );
    assert!(matches!(r.valor("N"), Some(Valor::Invalido { .. })));
    assert_eq!(r.valor("L"), Some(&Valor::Logico(false)));
}

#[test]
fn null_flags() {
    let dir = tempfile::tempdir().unwrap();
    // A admite NULL (bit 0), B no, C admite NULL (bit 1).
    let ruta = ConstructorDbf::vfp()
        .campo_flags("A", b'C', 3, 0, CAMPO_NULO)
        .campo("B", b'C', 3, 0)
        .campo_flags("C", b'N', 4, 0, CAMPO_NULO)
        .campo_flags("_NULLFLAGS", b'0', 1, 0, CAMPO_SISTEMA | CAMPO_BINARIO)
        .registro(b' ', &[b"abc", b"def", b"12", &[0b01]])
        .registro(b' ', &[b"abc", b"def", b"12", &[0b10]])
        .registro(b' ', &[b"abc", b"def", b"12", &[0b00]])
        .escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    let nombres: Vec<&str> = tabla
        .esquema()
        .campos()
        .iter()
        .map(|c| c.nombre.as_str())
        .collect();
    assert_eq!(nombres, ["A", "B", "C"], "_NullFlags no es visible");

    let r = tabla.registro(1).unwrap();
    assert_eq!(r.valor("A"), Some(&Valor::Nulo));
    assert_eq!(r.valor("B"), Some(&Valor::Texto("def".into())));
    assert_eq!(r.valor("C"), Some(&dec("12")));
    let r = tabla.registro(2).unwrap();
    assert_eq!(r.valor("A"), Some(&Valor::Texto("abc".into())));
    assert_eq!(r.valor("C"), Some(&Valor::Nulo));
    let r = tabla.registro(3).unwrap();
    assert!(!r.valores.contains(&Valor::Nulo));
}

#[test]
fn memo_con_otra_capitalizacion() {
    let dir = tempfile::tempdir().unwrap();
    let mut fpt = ConstructorFpt::nuevo(32);
    let bloque = fpt.agregar(1, b"hola");
    fpt.escribir(dir.path(), "DATOS.FPT");
    let ruta = ConstructorDbf::vfp()
        .campo("M", b'M', 4, 0)
        .registro(b' ', &[&bloque.to_le_bytes()])
        .escribir(dir.path(), "datos.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    assert!(tabla
        .diagnostico()
        .ruta_memo
        .as_ref()
        .unwrap()
        .ends_with("DATOS.FPT"));
    assert_eq!(
        tabla.registro(1).unwrap().valor("M"),
        Some(&Valor::Texto("hola".into()))
    );
}

/// En un sistema de archivos que distingue mayúsculas pueden coexistir dos
/// variantes del memo: se rechaza en lugar de elegir una al azar.
#[test]
fn memo_ambiguo() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("x.fpt"), b"a").unwrap();
    std::fs::write(dir.path().join("X.FPT"), b"b").unwrap();
    let distingue = std::fs::read(dir.path().join("x.fpt")).unwrap() == b"a";
    if !distingue {
        return; // sistema de archivos sin distinción de mayúsculas (Windows, macOS)
    }
    let ruta = ConstructorDbf::vfp()
        .campo("M", b'M', 4, 0)
        .registro(b' ', &[&0u32.to_le_bytes()])
        .escribir(dir.path(), "X.dbf");
    assert!(matches!(Tabla::abrir(&ruta), Err(Error::Ambiguo { .. })));
}

#[test]
fn memo_con_puntero_danado() {
    let dir = tempfile::tempdir().unwrap();
    let mut fpt = ConstructorFpt::nuevo(64);
    fpt.agregar(1, b"ok");
    fpt.escribir(dir.path(), "t.fpt");
    let ruta = ConstructorDbf::vfp()
        .campo("M", b'M', 4, 0)
        .registro(b' ', &[&9999u32.to_le_bytes()])
        .escribir(dir.path(), "t.dbf");
    let r = Tabla::abrir(&ruta).unwrap().registro(1).unwrap();
    assert!(matches!(r.valor("M"), Some(Valor::Invalido { .. })));
}

#[test]
fn lectura_agrupada_de_registros() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = ConstructorDbf::vfp().campo("N", b'N', 5, 0);
    for i in 1..=20 {
        let s = i.to_string();
        t = t.registro(b' ', &[s.as_bytes()]);
    }
    let ruta = t.escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    let rs = tabla.registros(&[9, 1, 2, 3, 9, 15]).unwrap();
    let nums: Vec<u32> = rs.iter().map(|r| r.numero).collect();
    assert_eq!(nums, [1, 2, 3, 9, 15]);
    for r in rs {
        assert_eq!(r.valor("N"), Some(&dec(&r.numero.to_string())));
    }
    assert!(matches!(
        tabla.registro(21),
        Err(Error::RegistroFueraDeRango { .. })
    ));
    assert!(matches!(
        tabla.registro(0),
        Err(Error::RegistroFueraDeRango { .. })
    ));
}

/// Más de un bloque de lectura: comprueba los límites entre bloques.
#[test]
fn recorrido_largo() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = ConstructorDbf::vfp()
        .campo("N", b'N', 8, 0)
        .campo("RELLENO", b'C', 200, 0);
    let total = 3000;
    for i in 1..=total {
        let s = i.to_string();
        t = t.registro(if i % 7 == 0 { b'*' } else { b' ' }, &[s.as_bytes(), b"x"]);
    }
    let ruta = t.escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    let mut esperado = 1;
    for r in tabla.recorrer() {
        let r = r.unwrap();
        assert_eq!(r.numero, esperado);
        assert_eq!(r.valor("N"), Some(&dec(&esperado.to_string())));
        esperado += 1;
    }
    assert_eq!(esperado, total + 1);
    assert_eq!(tabla.recorrer().sin_borrados().count(), 3000 - 3000 / 7);
    assert_eq!(tabla.recorrer().desde(2990).hasta(2995).count(), 6);
}

#[test]
fn recorte_y_codepage() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = ConstructorDbf::vfp()
        .campo("C", b'C', 8, 0)
        .registro(b' ', &[b"  Pe\xA4a"]);
    t.codepage = 0; // sin marca
    let ruta = t.escribir(dir.path(), "t.dbf");

    // Sin marca y sin opciones: cp1252 por omisión.
    let r = Tabla::abrir(&ruta).unwrap().registro(1).unwrap();
    assert_eq!(r.valor("C"), Some(&Valor::Texto("  Pe¤a".into())));

    let opciones = OpcionesApertura {
        codepage_por_omision: Codepage::Cp850,
        recorte: Recorte::Ambos,
        ..Default::default()
    };
    let r = Tabla::abrir_con(&ruta, opciones)
        .unwrap()
        .registro(1)
        .unwrap();
    assert_eq!(r.valor("C"), Some(&Valor::Texto("Peña".into())));
}

#[test]
fn dbase3_con_memo_dbt() {
    let dir = tempfile::tempdir().unwrap();
    let mut dbt = vec![0u8; 512];
    dbt.extend_from_slice(b"texto del memo\x1A\x1A");
    dbt.resize(1024, 0);
    std::fs::write(dir.path().join("viejo.dbt"), dbt).unwrap();
    let mut t = ConstructorDbf::dbase3()
        .campo("C", b'C', 4, 0)
        .campo("M", b'M', 10, 0)
        .registro(b' ', &[b"ab", b"         1"])
        .registro(b' ', &[b"cd", b""]);
    t.flags = 0;
    let ruta = t.escribir(dir.path(), "viejo.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    assert_eq!(
        tabla.registro(1).unwrap().valor("M"),
        Some(&Valor::Texto("texto del memo".into()))
    );
    assert_eq!(tabla.registro(2).unwrap().valor("M"), Some(&Valor::Vacio));
}

#[test]
fn refrescar_ve_registros_nuevos() {
    let dir = tempfile::tempdir().unwrap();
    let base = ConstructorDbf::vfp()
        .campo("X", b'C', 2, 0)
        .registro(b' ', &[b"a"]);
    let ruta = base.escribir(dir.path(), "t.dbf");
    let mut tabla = Tabla::abrir(&ruta).unwrap();
    assert_eq!(tabla.len(), 1);

    base.registro(b' ', &[b"b"]).escribir(dir.path(), "t.dbf");
    assert!(tabla.cambio().unwrap());
    assert_eq!(tabla.len(), 1, "la foto no cambia sola");
    assert!(tabla.refrescar().unwrap());
    assert_eq!(tabla.len(), 2);
    assert_eq!(
        tabla.registro(2).unwrap().valor("X"),
        Some(&Valor::Texto("b".into()))
    );
}

#[test]
fn cabecera_invalida() {
    let dir = tempfile::tempdir().unwrap();
    let ruta = dir.path().join("roto.dbf");
    std::fs::write(&ruta, [0x30u8; 10]).unwrap();
    assert!(matches!(
        Tabla::abrir(&ruta),
        Err(Error::CabeceraInvalida { .. })
    ));

    // Cabecera que declara más bytes de los que tiene el archivo.
    let mut b = ConstructorDbf::vfp().campo("X", b'C', 2, 0).bytes();
    b[8..10].copy_from_slice(&9000u16.to_le_bytes());
    b.truncate(400);
    std::fs::write(&ruta, b).unwrap();
    assert!(matches!(
        Tabla::abrir(&ruta),
        Err(Error::CabeceraInvalida { .. })
    ));
}

#[test]
fn varchar_con_longitud_variable() {
    let dir = tempfile::tempdir().unwrap();
    // V(6): bit 0 de _NullFlags indica que el último byte guarda la longitud.
    let ruta = ConstructorDbf::vfp()
        .campo("V", b'V', 6, 0)
        .campo_flags("_NULLFLAGS", b'0', 1, 0, CAMPO_SISTEMA | CAMPO_BINARIO)
        .registro(b' ', &[b"ab  \x00\x02", &[0b1]])
        .registro(b' ', &[b"abcdef", &[0b0]])
        .escribir(dir.path(), "t.dbf");
    let tabla = Tabla::abrir(&ruta).unwrap();
    assert_eq!(
        tabla.registro(1).unwrap().valor("V"),
        Some(&Valor::Texto("ab".into()))
    );
    assert_eq!(
        tabla.registro(2).unwrap().valor("V"),
        Some(&Valor::Texto("abcdef".into()))
    );
}

#[test]
fn json_de_valores() {
    let v = serde_json::to_value(dec("10.50")).unwrap();
    assert_eq!(v, serde_json::json!("10.5"));
    let v = serde_json::to_value(Valor::Invalido {
        bruto: vec![0xAB],
        motivo: "x".into(),
    })
    .unwrap();
    assert_eq!(v, serde_json::json!({"invalido": "x", "bruto": "ab"}));
    assert_eq!(
        serde_json::to_value(Valor::Vacio).unwrap(),
        serde_json::Value::Null
    );
}
