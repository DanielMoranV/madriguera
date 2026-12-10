//! Codificación de valores a los bytes de un campo: el inverso de
//! `Tabla::decodificar_campo`.
//!
//! Regla general: **nunca se pierde información en silencio**. Donde FoxPro
//! redondearía, truncaría o escribiría asteriscos, aquí se devuelve un error y
//! no se escribe nada.
//!
//! Los valores en blanco se escriben como los dejan las tablas reales: espacios
//! en `C`, `N`, `F`, `D` y `L`; ceros en `T`, `I`, `B` e `Y`.

use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};

use super::cabecera::{Campo, TipoCampo};
use super::valor::Valor;
use crate::codepage::Codepage;

/// Bytes de un campo listos para copiar en el registro, y si el campo queda
/// NULL (bit en `_NullFlags`).
///
/// Con NULL, `bytes` está vacío: VFP solo enciende el bit y deja el contenido
/// del campo como estaba (comprobado con VFP 9, `docs/vfp/5a_diferencial.prg`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Codificado {
    pub bytes: Vec<u8>,
    pub nulo: bool,
}

/// Datos que se guardan en el FPT para un memo `M`. Vacío significa «sin
/// memo» (puntero 0). NULL no pasa por aquí: lo resuelve [`codificar`].
pub(crate) fn datos_memo(
    campo: &Campo,
    valor: &Valor,
    codepage: Codepage,
) -> Result<Vec<u8>, String> {
    if campo.tipo != TipoCampo::Memo {
        return Err("solo se escriben memos M; general y blob no".into());
    }
    match valor {
        Valor::Vacio => Ok(Vec::new()),
        Valor::Texto(t) if !campo.es_binario() => codepage
            .codificar(t)
            .ok_or_else(|| format!("el texto tiene caracteres que no existen en {codepage}")),
        Valor::Texto(_) => Err("memo binario (NOCPTRANS): usar un valor binario".into()),
        Valor::Binario(b) if campo.es_binario() => Ok(b.clone()),
        otro => Err(tipo_incompatible(otro)),
    }
}

/// Día juliano del 1 de enero del año 1 d. C. menos uno (como en la lectura).
const DESFASE_JULIANO_CE: i64 = 1_721_425;

/// Codifica `valor` para `campo`. El error explica por qué no se puede guardar.
pub(crate) fn codificar(
    campo: &Campo,
    valor: &Valor,
    codepage: Codepage,
) -> Result<Codificado, String> {
    use TipoCampo::*;
    if campo.es_sistema() {
        return Err("es un campo de sistema".into());
    }
    let largo = campo.longitud;
    if matches!(valor, Valor::Nulo) {
        if !campo.admite_nulo() {
            return Err("el campo no admite NULL".into());
        }
        return Ok(Codificado {
            bytes: Vec::new(),
            nulo: true,
        });
    }
    if let Valor::Invalido { .. } = valor {
        return Err("no se puede escribir un valor inválido".into());
    }
    let bytes = match campo.tipo {
        Caracter => match valor {
            Valor::Vacio => vec![b' '; largo],
            Valor::Texto(t) => {
                if campo.es_binario() {
                    return Err("campo binario (NOCPTRANS): usar un valor binario".into());
                }
                let mut b = codepage.codificar(t).ok_or_else(|| {
                    format!("el texto tiene caracteres que no existen en {codepage}")
                })?;
                rellenar(&mut b, largo, b' ')?;
                b
            }
            Valor::Binario(b) if campo.es_binario() => {
                let mut b = b.clone();
                rellenar(&mut b, largo, b' ')?;
                b
            }
            otro => return Err(tipo_incompatible(otro)),
        },
        Numerico | Flotante => match valor {
            Valor::Vacio => vec![b' '; largo],
            otro => {
                let n = decimal(otro)?;
                numero_texto(n, largo, u32::from(campo.decimales))?
            }
        },
        Entero => {
            let n = match valor {
                Valor::Vacio => 0,
                Valor::Entero(i) => *i,
                otro => {
                    let d = decimal(otro)?;
                    if d.fract() != Decimal::ZERO {
                        return Err(format!("{d} no es un entero"));
                    }
                    d.to_i32()
                        .ok_or_else(|| format!("{d} no cabe en un entero de 4 bytes"))?
                }
            };
            n.to_le_bytes().to_vec()
        }
        Doble => {
            let f = match valor {
                Valor::Vacio => 0.0,
                Valor::Doble(f) => *f,
                Valor::Entero(i) => f64::from(*i),
                Valor::Numero(d) | Valor::Moneda(d) => {
                    let f = d
                        .to_f64()
                        .ok_or_else(|| format!("{d} no cabe en un doble"))?;
                    // Se acepta si es la forma más corta que identifica al
                    // doble (la que muestra cualquier lenguaje al imprimirlo).
                    let corta = f.to_string().parse::<Decimal>().ok();
                    if corta.map(|c| c.normalize()) != Some(d.normalize()) {
                        return Err(format!("{d} no se representa exacto en un doble"));
                    }
                    f
                }
                otro => return Err(tipo_incompatible(otro)),
            };
            if !f.is_finite() {
                return Err("un doble debe ser finito".into());
            }
            f.to_le_bytes().to_vec()
        }
        Moneda => {
            let d = match valor {
                Valor::Vacio => Decimal::ZERO,
                otro => decimal(otro)?,
            };
            if d.round_dp(4) != d {
                return Err(format!("{d} tiene más de 4 decimales"));
            }
            let escalado = d * Decimal::from(10_000);
            escalado
                .to_i64()
                .ok_or_else(|| format!("{d} no cabe en un campo moneda"))?
                .to_le_bytes()
                .to_vec()
        }
        Fecha => match valor {
            Valor::Vacio => vec![b' '; 8],
            Valor::Fecha(f) => fecha_texto(*f)?,
            otro => return Err(tipo_incompatible(otro)),
        },
        FechaHora => match valor {
            Valor::Vacio => vec![0; 8],
            Valor::FechaHora(f) => fecha_hora(*f)?,
            Valor::Fecha(f) => fecha_hora(f.and_hms_opt(0, 0, 0).expect("medianoche"))?,
            otro => return Err(tipo_incompatible(otro)),
        },
        Logico => match valor {
            Valor::Vacio => vec![b' '],
            Valor::Logico(true) => vec![b'T'],
            Valor::Logico(false) => vec![b'F'],
            otro => return Err(tipo_incompatible(otro)),
        },
        Memo | General | Blob => {
            return Err("los memos se escriben en el FPT, no en el registro".into())
        }
        Varchar | Varbinary => {
            return Err(
                "los campos V y Q aún no se escriben: el formato de relleno y de bits en \
                 _NullFlags está pendiente de verificar contra VFP"
                    .into(),
            )
        }
        NullFlags => return Err("es un campo de sistema".into()),
        Desconocido(t) => return Err(format!("tipo de campo desconocido '{}'", t as char)),
    };
    if bytes.len() != largo {
        return Err(format!(
            "el campo mide {largo} bytes y el valor codificado {}",
            bytes.len()
        ));
    }
    Ok(Codificado { bytes, nulo: false })
}

fn rellenar(b: &mut Vec<u8>, largo: usize, relleno: u8) -> Result<(), String> {
    if b.len() > largo {
        return Err(format!(
            "ocupa {} bytes y el campo solo tiene {largo}",
            b.len()
        ));
    }
    b.resize(largo, relleno);
    Ok(())
}

fn tipo_incompatible(v: &Valor) -> String {
    format!("tipo de valor incompatible con el campo: {v:?}")
}

fn decimal(v: &Valor) -> Result<Decimal, String> {
    match v {
        Valor::Numero(d) | Valor::Moneda(d) => Ok(*d),
        Valor::Entero(i) => Ok(Decimal::from(*i)),
        Valor::Doble(f) => Decimal::try_from(*f).map_err(|e| format!("{f}: {e}")),
        otro => Err(tipo_incompatible(otro)),
    }
}

/// Número alineado a la derecha con exactamente `decimales` decimales. Falla
/// si hay que redondear o si no cabe (FoxPro escribiría asteriscos).
fn numero_texto(n: Decimal, largo: usize, decimales: u32) -> Result<Vec<u8>, String> {
    let mut r = n.round_dp_with_strategy(decimales, RoundingStrategy::MidpointAwayFromZero);
    if r != n {
        return Err(format!(
            "{n} tiene más decimales que el campo ({decimales}); no se redondea"
        ));
    }
    r.rescale(decimales);
    if r.is_zero() {
        r.set_sign_positive(true);
    }
    let s = r.to_string();
    if s.len() > largo {
        return Err(format!(
            "{n} no cabe en {largo} posiciones con {decimales} decimales"
        ));
    }
    let mut v = vec![b' '; largo - s.len()];
    v.extend_from_slice(s.as_bytes());
    Ok(v)
}

fn fecha_texto(f: NaiveDate) -> Result<Vec<u8>, String> {
    if !(1..=9999).contains(&f.year()) {
        return Err(format!("año {} fuera de 1..9999", f.year()));
    }
    Ok(format!("{:04}{:02}{:02}", f.year(), f.month(), f.day()).into_bytes())
}

fn fecha_hora(f: NaiveDateTime) -> Result<Vec<u8>, String> {
    if !(1..=9999).contains(&f.year()) {
        return Err(format!("año {} fuera de 1..9999", f.year()));
    }
    if f.nanosecond() % 1_000_000 != 0 {
        return Err("VFP guarda milisegundos; el valor tiene más precisión".into());
    }
    let juliano = i64::from(f.date().num_days_from_ce()) + DESFASE_JULIANO_CE;
    let segundos = i64::from(f.num_seconds_from_midnight());
    let ms = if f.nanosecond() == 0 {
        milisegundos_vfp(juliano, segundos)
    } else {
        // VFP no produce milisegundos sueltos; otros programas sí. Se guardan
        // tal cual.
        segundos * 1000 + i64::from(f.nanosecond() / 1_000_000)
    };
    let mut v = (juliano as i32).to_le_bytes().to_vec();
    v.extend_from_slice(&(ms as i32).to_le_bytes());
    Ok(v)
}

/// Milisegundos que guarda VFP 9 para una hora en segundos exactos.
///
/// VFP calcula con la fecha-hora como un double (día juliano más fracción del
/// día) y trunca, así que a menudo guarda un milisegundo menos: las 08:30:15
/// del 10/12/2026 quedan como 30614999. Comprobado con VFP 9
/// (`docs/vfp/5a_diferencial.prg`) y con 673.879 de 673.925 valores de las
/// tablas reales.
fn milisegundos_vfp(juliano: i64, segundos: i64) -> i64 {
    let j = juliano as f64;
    let x = j + segundos as f64 / 86_400.0;
    ((x - j) * 86_400_000.0).floor() as i64
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::dbf::cabecera::CAMPO_NULO;

    fn campo(tipo: u8, longitud: usize, decimales: u8, flags: u8) -> Campo {
        Campo {
            nombre: "X".into(),
            tipo: TipoCampo::desde_byte(tipo),
            desplazamiento: 1,
            longitud,
            decimales,
            flags,
            autoinc_siguiente: 0,
            autoinc_paso: 0,
            bit_nulo: (flags & CAMPO_NULO != 0).then_some(0),
            bit_variable: None,
        }
    }

    fn cod(c: &Campo, v: Valor) -> Result<Vec<u8>, String> {
        codificar(c, &v, Codepage::Windows1252).map(|c| c.bytes)
    }

    #[test]
    fn caracter() {
        let c = campo(b'C', 6, 0, 0);
        assert_eq!(cod(&c, Valor::Texto("Peña".into())).unwrap(), b"Pe\xf1a  ");
        assert_eq!(cod(&c, Valor::Vacio).unwrap(), b"      ");
        assert!(cod(&c, Valor::Texto("demasiado".into())).is_err());
        assert!(cod(&c, Valor::Texto("€uro€€".into())).is_ok());
        assert!(cod(&c, Valor::Texto("日本".into())).is_err());
        assert!(cod(&c, Valor::Numero(Decimal::ONE)).is_err());
    }

    #[test]
    fn numerico() {
        let c = campo(b'N', 8, 2, 0);
        let d = |s: &str| Valor::Numero(s.parse().unwrap());
        assert_eq!(cod(&c, d("12.5")).unwrap(), b"   12.50");
        assert_eq!(cod(&c, d("-3")).unwrap(), b"   -3.00");
        assert_eq!(cod(&c, d("0")).unwrap(), b"    0.00");
        assert_eq!(cod(&c, Valor::Entero(7)).unwrap(), b"    7.00");
        assert_eq!(cod(&c, Valor::Vacio).unwrap(), b"        ");
        assert!(cod(&c, d("1.005")).is_err(), "no se redondea");
        assert!(cod(&c, d("123456.00")).is_err(), "no cabe");
        let e = campo(b'N', 4, 0, 0);
        assert_eq!(cod(&e, d("9999")).unwrap(), b"9999");
        assert!(cod(&e, d("10000")).is_err());
    }

    #[test]
    fn binarios_y_moneda() {
        assert_eq!(
            cod(&campo(b'I', 4, 0, 0), Valor::Entero(-2)).unwrap(),
            (-2i32).to_le_bytes()
        );
        assert!(cod(&campo(b'I', 4, 0, 0), Valor::Numero("1.5".parse().unwrap())).is_err());
        assert_eq!(
            cod(&campo(b'B', 8, 2, 0), Valor::Doble(1.25)).unwrap(),
            1.25f64.to_le_bytes()
        );
        let y = campo(b'Y', 8, 4, 0);
        assert_eq!(
            cod(&y, Valor::Moneda("12.3456".parse().unwrap())).unwrap(),
            123_456i64.to_le_bytes()
        );
        assert!(cod(&y, Valor::Moneda("0.00001".parse().unwrap())).is_err());
    }

    #[test]
    fn fechas_y_logicos() {
        let f = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert_eq!(
            cod(&campo(b'D', 8, 0, 0), Valor::Fecha(f)).unwrap(),
            b"20261210"
        );
        assert_eq!(
            cod(&campo(b'D', 8, 0, 0), Valor::Vacio).unwrap(),
            b"        "
        );
        let t = campo(b'T', 8, 0, 0);
        assert_eq!(cod(&t, Valor::Vacio).unwrap(), [0u8; 8]);
        let fh = f.and_hms_milli_opt(13, 45, 7, 250).unwrap();
        let b = cod(&t, Valor::FechaHora(fh)).unwrap();
        assert_eq!(i32::from_le_bytes(b[0..4].try_into().unwrap()), 2_461_385);
        assert_eq!(i32::from_le_bytes(b[4..8].try_into().unwrap()), 49_507_250);
        // Segundos exactos: el mismo truncado que VFP.
        let ms = |b: Vec<u8>| i32::from_le_bytes(b[4..8].try_into().unwrap());
        let a_las = |h, m, s| Valor::FechaHora(f.and_hms_opt(h, m, s).unwrap());
        assert_eq!(ms(cod(&t, a_las(8, 30, 15)).unwrap()), 30_614_999);
        assert_eq!(ms(cod(&t, a_las(12, 0, 0)).unwrap()), 43_200_000);
        assert_eq!(ms(cod(&t, a_las(0, 0, 0)).unwrap()), 0);
        let otra = NaiveDate::from_ymd_opt(2021, 6, 23).unwrap();
        let dato_real = Valor::FechaHora(otra.and_hms_opt(7, 16, 17).unwrap());
        assert_eq!(ms(cod(&t, dato_real).unwrap()), 26_176_999);
        let l = campo(b'L', 1, 0, 0);
        assert_eq!(cod(&l, Valor::Logico(true)).unwrap(), b"T");
        assert_eq!(cod(&l, Valor::Vacio).unwrap(), b" ");
    }

    #[test]
    fn nulos_y_no_soportados() {
        assert!(cod(&campo(b'C', 3, 0, 0), Valor::Nulo).is_err());
        let r = codificar(
            &campo(b'D', 8, 0, CAMPO_NULO),
            &Valor::Nulo,
            Codepage::Windows1252,
        )
        .unwrap();
        assert!(r.nulo);
        assert!(cod(&campo(b'M', 4, 0, 0), Valor::Texto("x".into())).is_err());
        assert!(cod(&campo(b'V', 10, 0, 0), Valor::Texto("x".into())).is_err());
    }
}
