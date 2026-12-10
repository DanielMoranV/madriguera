//! Valores de los campos.

use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use serde::ser::{Serialize, SerializeMap, Serializer};

/// Valor de un campo ya decodificado.
///
/// FoxPro distingue entre un campo **vacío** (`EMPTY()`: espacios, fecha en
/// blanco, lógico sin valor) y un campo **NULL** (`ISNULL()`, marcado en
/// `_NullFlags`). El motor conserva esa diferencia.
#[derive(Debug, Clone, PartialEq)]
pub enum Valor {
    /// NULL según `_NullFlags`.
    Nulo,
    /// Campo en blanco: número, fecha, lógico o memo sin contenido.
    Vacio,
    Texto(String),
    Numero(Decimal),
    Entero(i32),
    Doble(f64),
    Moneda(Decimal),
    Logico(bool),
    Fecha(NaiveDate),
    FechaHora(NaiveDateTime),
    Binario(Vec<u8>),
    /// El contenido del campo no se pudo interpretar. Se conservan los bytes
    /// originales: una fecha corrupta no debe impedir leer el resto de la tabla.
    Invalido {
        bruto: Vec<u8>,
        motivo: String,
    },
}

impl Valor {
    pub fn es_nulo_o_vacio(&self) -> bool {
        matches!(self, Valor::Nulo | Valor::Vacio)
    }

    /// Texto, si el valor es de tipo carácter o memo de texto.
    pub fn como_texto(&self) -> Option<&str> {
        match self {
            Valor::Texto(t) => Some(t),
            _ => None,
        }
    }
}

/// En JSON: NULL y vacío se escriben como `null`; números decimales como
/// texto para no perder precisión; fechas en ISO 8601; binarios en hexadecimal;
/// los inválidos como objeto `{"invalido": motivo, "bruto": hex}`.
impl Serialize for Valor {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Valor::Nulo | Valor::Vacio => s.serialize_none(),
            Valor::Texto(t) => s.serialize_str(t),
            Valor::Numero(d) | Valor::Moneda(d) => s.serialize_str(&d.normalize().to_string()),
            Valor::Entero(i) => s.serialize_i32(*i),
            Valor::Doble(f) => s.serialize_f64(*f),
            Valor::Logico(b) => s.serialize_bool(*b),
            Valor::Fecha(f) => s.serialize_str(&f.format("%Y-%m-%d").to_string()),
            Valor::FechaHora(f) => s.serialize_str(&f.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()),
            Valor::Binario(b) => s.serialize_str(&hex(b)),
            Valor::Invalido { bruto, motivo } => {
                let mut m = s.serialize_map(Some(2))?;
                m.serialize_entry("invalido", motivo)?;
                m.serialize_entry("bruto", &hex(bruto))?;
                m.end()
            }
        }
    }
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}
