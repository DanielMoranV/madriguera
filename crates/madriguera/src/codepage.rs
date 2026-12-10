//! Codepages de las tablas.
//!
//! El byte 29 de la cabecera DBF indica la codepage. Muchas tablas antiguas lo
//! tienen en 0 (sin marca); en ese caso se usa la codepage por omisión que
//! indique quien abre la tabla, que en instalaciones en español suele ser
//! Windows-1252.

use std::fmt;
use std::str::FromStr;

use oem_cp::code_table as tablas;

use crate::error::Error;

/// Codepage con la que se decodifican los textos de una tabla.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codepage {
    Cp437,
    Cp737,
    Cp850,
    Cp852,
    Cp865,
    Cp866,
    Windows874,
    Windows1250,
    Windows1251,
    Windows1252,
    Windows1253,
    Windows1254,
    Windows1255,
    Windows1256,
    ShiftJis,
    Gbk,
    EucKr,
    Big5,
}

impl Codepage {
    /// Codepage por omisión cuando la tabla no trae marca.
    pub const POR_OMISION: Codepage = Codepage::Windows1252;

    /// Interpreta la marca de codepage de la cabecera (byte 29).
    ///
    /// Devuelve `None` si la marca es 0 o no está soportada.
    pub fn desde_marca(marca: u8) -> Option<Self> {
        use Codepage::*;
        Some(match marca {
            0x01 => Cp437,
            0x02 => Cp850,
            0x03 => Windows1252,
            0x64 => Cp852,
            0x65 => Cp866,
            0x66 => Cp865,
            0x6A => Cp737,
            0x78 => Big5,
            0x79 => EucKr,
            0x7A => Gbk,
            0x7B => ShiftJis,
            0x7C => Windows874,
            0x7D => Windows1255,
            0x7E => Windows1256,
            0xC8 => Windows1250,
            0xC9 => Windows1251,
            0xCA => Windows1254,
            0xCB => Windows1253,
            _ => return None,
        })
    }

    /// Marca de cabecera correspondiente.
    pub fn marca(self) -> u8 {
        use Codepage::*;
        match self {
            Cp437 => 0x01,
            Cp850 => 0x02,
            Windows1252 => 0x03,
            Cp852 => 0x64,
            Cp866 => 0x65,
            Cp865 => 0x66,
            Cp737 => 0x6A,
            Big5 => 0x78,
            EucKr => 0x79,
            Gbk => 0x7A,
            ShiftJis => 0x7B,
            Windows874 => 0x7C,
            Windows1255 => 0x7D,
            Windows1256 => 0x7E,
            Windows1250 => 0xC8,
            Windows1251 => 0xC9,
            Windows1254 => 0xCA,
            Windows1253 => 0xCB,
        }
    }

    /// Decodifica bytes a texto. Nunca falla: los bytes que no existen en la
    /// codepage se sustituyen por U+FFFD.
    pub fn decodificar(self, bytes: &[u8]) -> String {
        if let Some(tabla) = self.tabla_oem_decodificar() {
            return oem_cp::decode_string_complete_table(bytes, tabla);
        }
        self.codificacion_web()
            .decode_without_bom_handling(bytes)
            .0
            .into_owned()
    }

    /// Codifica texto en la codepage. `None` si algún carácter no existe en
    /// ella (no se sustituye: una clave de búsqueda alterada encontraría otra
    /// cosa).
    pub fn codificar(self, texto: &str) -> Option<Vec<u8>> {
        if let Some(tabla) = self.tabla_oem_codificar() {
            return oem_cp::encode_string_checked(texto, tabla);
        }
        let (bytes, _, con_errores) = self.codificacion_web().encode(texto);
        (!con_errores).then(|| bytes.into_owned())
    }

    /// La codepage usa un byte por carácter.
    pub fn es_de_un_byte(self) -> bool {
        !matches!(
            self,
            Codepage::ShiftJis | Codepage::Gbk | Codepage::EucKr | Codepage::Big5
        )
    }

    /// `UPPER()` sobre bytes: conserva la longitud. Un carácter cuya mayúscula
    /// no existe en la codepage (o no es un solo carácter) queda igual. En
    /// codepages de varios bytes solo se convierten las letras ASCII.
    pub fn mayusculas(self, bytes: &[u8]) -> Vec<u8> {
        self.convertir_caso(bytes, true)
    }

    /// `LOWER()` sobre bytes; mismas reglas que [`Codepage::mayusculas`].
    pub fn minusculas(self, bytes: &[u8]) -> Vec<u8> {
        self.convertir_caso(bytes, false)
    }

    fn convertir_caso(self, bytes: &[u8], mayus: bool) -> Vec<u8> {
        if !self.es_de_un_byte() {
            return if mayus {
                bytes.to_ascii_uppercase()
            } else {
                bytes.to_ascii_lowercase()
            };
        }
        bytes
            .iter()
            .map(|&b| {
                if b < 0x80 {
                    return if mayus {
                        b.to_ascii_uppercase()
                    } else {
                        b.to_ascii_lowercase()
                    };
                }
                let c = self.decodificar(&[b]);
                let convertido: String = if mayus {
                    c.to_uppercase()
                } else {
                    c.to_lowercase()
                };
                if convertido.chars().count() != 1 {
                    return b;
                }
                match self.codificar(&convertido) {
                    Some(v) if v.len() == 1 => v[0],
                    _ => b,
                }
            })
            .collect()
    }

    fn tabla_oem_decodificar(self) -> Option<&'static [char; 128]> {
        use Codepage::*;
        match self {
            Cp437 => Some(&tablas::DECODING_TABLE_CP437),
            Cp737 => Some(&tablas::DECODING_TABLE_CP737),
            Cp850 => Some(&tablas::DECODING_TABLE_CP850),
            Cp852 => Some(&tablas::DECODING_TABLE_CP852),
            Cp865 => Some(&tablas::DECODING_TABLE_CP865),
            _ => None,
        }
    }

    fn tabla_oem_codificar(self) -> Option<&'static oem_cp::OEMCPHashMap<char, u8>> {
        use Codepage::*;
        match self {
            Cp437 => Some(&tablas::ENCODING_TABLE_CP437),
            Cp737 => Some(&tablas::ENCODING_TABLE_CP737),
            Cp850 => Some(&tablas::ENCODING_TABLE_CP850),
            Cp852 => Some(&tablas::ENCODING_TABLE_CP852),
            Cp865 => Some(&tablas::ENCODING_TABLE_CP865),
            _ => None,
        }
    }

    fn codificacion_web(self) -> &'static encoding_rs::Encoding {
        use Codepage::*;
        match self {
            Cp866 => encoding_rs::IBM866,
            Windows874 => encoding_rs::WINDOWS_874,
            Windows1250 => encoding_rs::WINDOWS_1250,
            Windows1251 => encoding_rs::WINDOWS_1251,
            Windows1252 => encoding_rs::WINDOWS_1252,
            Windows1253 => encoding_rs::WINDOWS_1253,
            Windows1254 => encoding_rs::WINDOWS_1254,
            Windows1255 => encoding_rs::WINDOWS_1255,
            Windows1256 => encoding_rs::WINDOWS_1256,
            ShiftJis => encoding_rs::SHIFT_JIS,
            Gbk => encoding_rs::GBK,
            EucKr => encoding_rs::EUC_KR,
            Big5 => encoding_rs::BIG5,
            // Las OEM usan las tablas de oem_cp; esta rama no se alcanza.
            Cp437 | Cp737 | Cp850 | Cp852 | Cp865 => encoding_rs::WINDOWS_1252,
        }
    }

    fn nombre(self) -> &'static str {
        use Codepage::*;
        match self {
            Cp437 => "cp437",
            Cp737 => "cp737",
            Cp850 => "cp850",
            Cp852 => "cp852",
            Cp865 => "cp865",
            Cp866 => "cp866",
            Windows874 => "cp874",
            Windows1250 => "cp1250",
            Windows1251 => "cp1251",
            Windows1252 => "cp1252",
            Windows1253 => "cp1253",
            Windows1254 => "cp1254",
            Windows1255 => "cp1255",
            Windows1256 => "cp1256",
            ShiftJis => "cp932",
            Gbk => "cp936",
            EucKr => "cp949",
            Big5 => "cp950",
        }
    }
}

impl fmt::Display for Codepage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.nombre())
    }
}

impl FromStr for Codepage {
    type Err = Error;

    /// Acepta `cp1252`, `1252`, `windows-1252`, `latin1` (alias de 1252), etc.
    fn from_str(texto: &str) -> Result<Self, Self::Err> {
        use Codepage::*;
        let t = texto.trim().to_ascii_lowercase();
        let t = t
            .strip_prefix("windows-")
            .or_else(|| t.strip_prefix("cp"))
            .or_else(|| t.strip_prefix("ibm"))
            .unwrap_or(&t);
        Ok(match t {
            "437" => Cp437,
            "737" => Cp737,
            "850" => Cp850,
            "852" => Cp852,
            "865" => Cp865,
            "866" => Cp866,
            "874" => Windows874,
            "1250" => Windows1250,
            "1251" => Windows1251,
            "1252" | "latin1" => Windows1252,
            "1253" => Windows1253,
            "1254" => Windows1254,
            "1255" => Windows1255,
            "1256" => Windows1256,
            "932" | "shift_jis" => ShiftJis,
            "936" | "gbk" => Gbk,
            "949" | "euc-kr" => EucKr,
            "950" | "big5" => Big5,
            _ => return Err(Error::CodepageNoSoportada(texto.to_string())),
        })
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn marcas_ida_y_vuelta() {
        for marca in 0..=255u8 {
            if let Some(cp) = Codepage::desde_marca(marca) {
                assert_eq!(cp.marca(), marca);
            }
        }
    }

    #[test]
    fn acentos_en_1252_y_850() {
        // "Peña" en cp1252: ñ = 0xF1; en cp850: ñ = 0xA4.
        assert_eq!(Codepage::Windows1252.decodificar(b"Pe\xF1a"), "Peña");
        assert_eq!(Codepage::Cp850.decodificar(b"Pe\xA4a"), "Peña");
    }

    #[test]
    fn nombres() {
        assert_eq!("cp1252".parse::<Codepage>().unwrap(), Codepage::Windows1252);
        assert_eq!(
            "windows-1252".parse::<Codepage>().unwrap(),
            Codepage::Windows1252
        );
        assert_eq!("850".parse::<Codepage>().unwrap(), Codepage::Cp850);
        assert!("klingon".parse::<Codepage>().is_err());
    }
}

#[cfg(test)]
mod pruebas_codificar {
    use super::*;

    #[test]
    fn codificar_ida_y_vuelta() {
        for cp in [Codepage::Windows1252, Codepage::Cp850, Codepage::Cp437] {
            let b = cp.codificar("Peña Ñandú").unwrap();
            assert_eq!(b.len(), 10, "{cp}");
            assert_eq!(cp.decodificar(&b), "Peña Ñandú");
        }
        assert_eq!(Codepage::Windows1252.codificar("ñ").unwrap(), [0xF1]);
        assert_eq!(Codepage::Cp850.codificar("ñ").unwrap(), [0xA4]);
        // Un carácter que no existe en la página no se puede codificar.
        assert!(Codepage::Windows1252.codificar("日").is_none());
    }

    #[test]
    fn mayusculas_conservan_longitud() {
        let cp = Codepage::Windows1252;
        let b = cp.codificar("peña ß").unwrap();
        let m = cp.mayusculas(&b);
        assert_eq!(m.len(), b.len());
        // ß no tiene mayúscula de un carácter: se queda igual.
        assert_eq!(cp.decodificar(&m), "PEÑA ß");
        assert_eq!(cp.decodificar(&cp.minusculas(&m)), "peña ß");
    }
}
