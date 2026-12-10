//! Cabecera de un archivo DBF y descriptores de campo.
//!
//! Estructura (Visual FoxPro; dBase y FoxPro 2 comparten los primeros 32 bytes):
//!
//! ```text
//! 0      versión (0x30 VFP, 0x31 VFP con autoinc, 0x32 VFP con varchar, 0x03 dBase III, 0xF5 FoxPro 2 con memo...)
//! 1..3   última actualización AA MM DD (VFP y FoxPro: año % 100; dBase III: año - 1900)
//! 4..7   número de registros según la cabecera (u32 LE) — NO es fiable, ver `Tabla`
//! 8..9   longitud de la cabecera (u16 LE)
//! 10..11 longitud del registro, incluido el byte de borrado (u16 LE)
//! 28     flags de tabla: 0x01 tiene CDX, 0x02 tiene memo, 0x04 pertenece a un DBC
//! 29     marca de codepage
//! 32..   descriptores de 32 bytes, terminados por 0x0D
//!        en VFP siguen 263 bytes con la ruta del DBC (backlink)
//! ```
//!
//! Descriptor de campo:
//!
//! ```text
//! 0..10  nombre (rellenado con 0x00)
//! 11     tipo
//! 12..15 desplazamiento dentro del registro (u32 LE; 0 en formatos antiguos)
//! 16     longitud
//! 17     decimales
//! 18     flags: 0x01 sistema, 0x02 admite NULL, 0x04 binario, 0x0C autoincremental
//! 19..22 siguiente valor autoincremental (u32 LE)
//! 23     paso del autoincremental
//! ```

use chrono::NaiveDate;

use crate::codepage::Codepage;

/// Flag de tabla: tiene índice estructural `.cdx`.
pub const TABLA_CDX: u8 = 0x01;
/// Flag de tabla: tiene archivo memo.
pub const TABLA_MEMO: u8 = 0x02;
/// Flag de tabla: pertenece a un contenedor de base de datos (DBC).
pub const TABLA_DBC: u8 = 0x04;

/// Flag de campo: campo de sistema (p. ej. `_NullFlags`).
pub const CAMPO_SISTEMA: u8 = 0x01;
/// Flag de campo: admite NULL.
pub const CAMPO_NULO: u8 = 0x02;
/// Flag de campo: binario (`NOCPTRANS`), sin traducción de codepage.
pub const CAMPO_BINARIO: u8 = 0x04;
/// Flag de campo: autoincremental (bits 0x04 | 0x08).
pub const CAMPO_AUTOINC: u8 = 0x0C;

/// Tipo de un campo DBF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TipoCampo {
    /// `C` carácter
    Caracter,
    /// `N` numérico (texto ASCII)
    Numerico,
    /// `F` flotante (texto ASCII, igual que `N`)
    Flotante,
    /// `I` entero de 4 bytes
    Entero,
    /// `B` doble de 8 bytes
    Doble,
    /// `Y` moneda: entero de 8 bytes con 4 decimales implícitos
    Moneda,
    /// `D` fecha `AAAAMMDD`
    Fecha,
    /// `T` fecha y hora: día juliano + milisegundos
    FechaHora,
    /// `L` lógico
    Logico,
    /// `M` memo
    Memo,
    /// `G` general (OLE), guardado en el memo
    General,
    /// `W` blob, guardado en el memo
    Blob,
    /// `V` varchar
    Varchar,
    /// `Q` varbinary
    Varbinary,
    /// `0` campo de sistema `_NullFlags`
    NullFlags,
    /// Tipo desconocido; se conserva la letra.
    Desconocido(u8),
}

impl TipoCampo {
    pub fn desde_byte(b: u8) -> Self {
        use TipoCampo::*;
        match b {
            b'C' => Caracter,
            b'N' => Numerico,
            b'F' => Flotante,
            b'I' => Entero,
            b'B' => Doble,
            b'Y' => Moneda,
            b'D' => Fecha,
            b'T' => FechaHora,
            b'L' => Logico,
            b'M' => Memo,
            b'G' => General,
            b'W' => Blob,
            b'V' => Varchar,
            b'Q' => Varbinary,
            b'0' => NullFlags,
            otro => Desconocido(otro),
        }
    }

    /// Letra del tipo, como la muestra FoxPro.
    pub fn letra(self) -> char {
        use TipoCampo::*;
        match self {
            Caracter => 'C',
            Numerico => 'N',
            Flotante => 'F',
            Entero => 'I',
            Doble => 'B',
            Moneda => 'Y',
            Fecha => 'D',
            FechaHora => 'T',
            Logico => 'L',
            Memo => 'M',
            General => 'G',
            Blob => 'W',
            Varchar => 'V',
            Varbinary => 'Q',
            NullFlags => '0',
            Desconocido(b) => b as char,
        }
    }

    /// El dato vive en el archivo memo y el campo guarda un número de bloque.
    pub fn usa_memo(self) -> bool {
        matches!(self, TipoCampo::Memo | TipoCampo::General | TipoCampo::Blob)
    }

    /// Tipos de longitud variable, que reservan un bit en `_NullFlags`.
    pub fn es_variable(self) -> bool {
        matches!(self, TipoCampo::Varchar | TipoCampo::Varbinary)
    }
}

/// Descriptor de un campo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Campo {
    /// Nombre en mayúsculas.
    pub nombre: String,
    pub tipo: TipoCampo,
    /// Posición dentro del registro, contando el byte de borrado (el primer
    /// campo empieza en 1).
    pub desplazamiento: usize,
    pub longitud: usize,
    pub decimales: u8,
    /// Flags crudos del descriptor (byte 18).
    pub flags: u8,
    /// Siguiente valor del autoincremental (solo si [`Campo::es_autoinc`]).
    pub autoinc_siguiente: u32,
    /// Paso del autoincremental.
    pub autoinc_paso: u8,
    /// Bit en `_NullFlags` que indica NULL, si el campo lo admite.
    pub bit_nulo: Option<usize>,
    /// Bit en `_NullFlags` que indica longitud variable (solo `V`/`Q`).
    pub bit_variable: Option<usize>,
}

impl Campo {
    pub fn es_sistema(&self) -> bool {
        self.flags & CAMPO_SISTEMA != 0 || self.tipo == TipoCampo::NullFlags
    }
    pub fn admite_nulo(&self) -> bool {
        self.flags & CAMPO_NULO != 0
    }
    pub fn es_binario(&self) -> bool {
        self.flags & CAMPO_BINARIO != 0
    }
    pub fn es_autoinc(&self) -> bool {
        self.flags & CAMPO_AUTOINC == CAMPO_AUTOINC
    }
}

/// Familia del formato, deducida del byte de versión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Formato {
    /// Visual FoxPro (0x30, 0x31, 0x32).
    VisualFoxPro,
    /// FoxPro 2.x / FoxBASE (0xF5, 0xFB...).
    FoxPro,
    /// dBase III/IV y compatibles.
    DBase,
}

/// Cabecera de una tabla.
#[derive(Debug, Clone)]
pub struct Cabecera {
    pub version: u8,
    pub formato: Formato,
    /// Fecha de última actualización; `None` si está vacía o es inválida.
    pub ultima_actualizacion: Option<NaiveDate>,
    /// Número de registros según la cabecera. Puede ser menor que el real.
    pub registros_cabecera: u32,
    pub longitud_cabecera: usize,
    pub longitud_registro: usize,
    pub flags: u8,
    pub marca_codepage: u8,
    /// Todos los campos, incluidos los de sistema, en orden físico.
    pub campos: Vec<Campo>,
    /// Ruta del DBC al que pertenece la tabla (VFP), si la hay.
    pub dbc: Option<String>,
    /// Índice dentro de `campos` del campo `_NullFlags`, si existe.
    pub indice_nullflags: Option<usize>,
    /// Problemas no fatales encontrados al leer la cabecera.
    pub anomalias: Vec<String>,
}

impl Cabecera {
    pub fn tiene_cdx(&self) -> bool {
        self.flags & TABLA_CDX != 0
    }
    pub fn tiene_memo(&self) -> bool {
        self.flags & TABLA_MEMO != 0
    }
    pub fn pertenece_a_dbc(&self) -> bool {
        self.flags & TABLA_DBC != 0
    }
    pub fn codepage(&self) -> Option<Codepage> {
        Codepage::desde_marca(self.marca_codepage)
    }
    /// Campos visibles (sin los de sistema).
    pub fn campos_visibles(&self) -> impl Iterator<Item = &Campo> {
        self.campos.iter().filter(|c| !c.es_sistema())
    }

    /// Interpreta la cabecera. `bytes` debe contener al menos los primeros 32
    /// bytes; si no alcanza para todos los descriptores se indica en el error,
    /// junto con la longitud necesaria, mediante [`ErrorCabecera::Corta`].
    pub fn interpretar(bytes: &[u8]) -> Result<Self, ErrorCabecera> {
        if bytes.len() < 32 {
            return Err(ErrorCabecera::Corta { necesarios: 32 });
        }
        let version = bytes[0];
        let formato = match version {
            0x30..=0x32 => Formato::VisualFoxPro,
            0xF5 | 0xFB => Formato::FoxPro,
            _ => Formato::DBase,
        };
        let longitud_cabecera = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        let longitud_registro = u16::from_le_bytes([bytes[10], bytes[11]]) as usize;
        if longitud_cabecera < 33 {
            return Err(ErrorCabecera::Invalida(format!(
                "longitud de cabecera {longitud_cabecera} menor que el mínimo (33)"
            )));
        }
        if longitud_registro < 1 {
            return Err(ErrorCabecera::Invalida(
                "longitud de registro 0".to_string(),
            ));
        }
        if bytes.len() < longitud_cabecera {
            return Err(ErrorCabecera::Corta {
                necesarios: longitud_cabecera,
            });
        }

        let mut anomalias = Vec::new();
        let ultima_actualizacion = fecha_cabecera(bytes[1], bytes[2], bytes[3]);
        let registros_cabecera = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let flags = bytes[28];
        let marca_codepage = bytes[29];

        let mut campos = Vec::new();
        let mut pos = 32;
        let mut desplazamiento = 1usize;
        let mut terminador = None;
        while pos < longitud_cabecera {
            if bytes[pos] == 0x0D {
                terminador = Some(pos);
                break;
            }
            if pos + 32 > longitud_cabecera {
                anomalias.push(format!(
                    "descriptor de campo incompleto en el byte {pos}; sin terminador 0x0D"
                ));
                break;
            }
            let d = &bytes[pos..pos + 32];
            let fin_nombre = d[..11].iter().position(|&b| b == 0).unwrap_or(11);
            // Los nombres de campo son ASCII; se decodifican con pérdida por si acaso.
            let nombre = String::from_utf8_lossy(&d[..fin_nombre])
                .trim()
                .to_ascii_uppercase();
            let tipo = TipoCampo::desde_byte(d[11]);
            let desplazamiento_declarado =
                u32::from_le_bytes([d[12], d[13], d[14], d[15]]) as usize;
            let longitud = d[16] as usize;
            if formato == Formato::VisualFoxPro
                && desplazamiento_declarado != 0
                && desplazamiento_declarado != desplazamiento
            {
                anomalias.push(format!(
                    "campo {nombre}: desplazamiento declarado {desplazamiento_declarado}, calculado {desplazamiento}; se usa el calculado"
                ));
            }
            campos.push(Campo {
                nombre,
                tipo,
                desplazamiento,
                longitud,
                decimales: d[17],
                flags: d[18],
                autoinc_siguiente: u32::from_le_bytes([d[19], d[20], d[21], d[22]]),
                autoinc_paso: d[23],
                bit_nulo: None,
                bit_variable: None,
            });
            desplazamiento += longitud;
            pos += 32;
        }

        if campos.is_empty() {
            return Err(ErrorCabecera::Invalida("la tabla no tiene campos".into()));
        }
        if desplazamiento != longitud_registro {
            anomalias.push(format!(
                "la suma de longitudes de campo más el byte de borrado es {desplazamiento}, pero la cabecera declara registros de {longitud_registro} bytes"
            ));
        }

        // Asignación de bits en _NullFlags, en orden de campos.
        // PENDIENTE DE VERIFICAR CONTRA VFP: el orden relativo entre el bit de
        // longitud variable y el bit de NULL en un campo V/Q que admite NULL.
        // En las tablas reales revisadas no hay campos V ni Q.
        let mut siguiente_bit = 0usize;
        for campo in campos.iter_mut() {
            if campo.es_sistema() {
                continue;
            }
            if campo.tipo.es_variable() {
                campo.bit_variable = Some(siguiente_bit);
                siguiente_bit += 1;
            }
            if campo.admite_nulo() {
                campo.bit_nulo = Some(siguiente_bit);
                siguiente_bit += 1;
            }
        }
        let indice_nullflags = campos.iter().position(|c| c.tipo == TipoCampo::NullFlags);
        if let Some(i) = indice_nullflags {
            let capacidad = campos[i].longitud * 8;
            if siguiente_bit > capacidad {
                anomalias.push(format!(
                    "_NullFlags tiene {capacidad} bits pero se necesitan {siguiente_bit}"
                ));
            }
        } else if siguiente_bit > 0 {
            anomalias.push(
                "hay campos que admiten NULL o de longitud variable pero no existe _NullFlags"
                    .into(),
            );
        }

        let dbc = match (formato, terminador) {
            (Formato::VisualFoxPro, Some(t)) => {
                let resto = &bytes[(t + 1).min(longitud_cabecera)..longitud_cabecera];
                let fin = resto.iter().position(|&b| b == 0).unwrap_or(resto.len());
                let texto = String::from_utf8_lossy(&resto[..fin]).trim().to_string();
                (!texto.is_empty()).then_some(texto)
            }
            _ => None,
        };

        Ok(Cabecera {
            version,
            formato,
            ultima_actualizacion,
            registros_cabecera,
            longitud_cabecera,
            longitud_registro,
            flags,
            marca_codepage,
            campos,
            dbc,
            indice_nullflags,
            anomalias,
        })
    }
}

/// Error al interpretar una cabecera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCabecera {
    /// Hacen falta más bytes; volver a llamar con al menos `necesarios`.
    Corta {
        necesarios: usize,
    },
    Invalida(String),
}

/// Fecha de última actualización de la cabecera.
///
/// VFP y FoxPro guardan el año con dos dígitos (23 para 2023); dBase III guarda
/// `año - 1900` (123 para 2023). Un valor de 100 o más es siempre dBase III; por
/// debajo se usa una ventana: 80..=99 es 1980..=1999 y 0..=79 es 2000..=2079.
fn fecha_cabecera(aa: u8, mm: u8, dd: u8) -> Option<NaiveDate> {
    let aa = i32::from(aa);
    let anio = if aa < 80 { 2000 + aa } else { 1900 + aa };
    NaiveDate::from_ymd_opt(anio, u32::from(mm), u32::from(dd))
}

#[cfg(test)]
mod pruebas_fecha {
    use super::fecha_cabecera;
    use chrono::NaiveDate;

    fn f(a: i32, m: u32, d: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(a, m, d)
    }

    #[test]
    fn anio_de_dos_digitos_de_vfp() {
        assert_eq!(fecha_cabecera(23, 7, 21), f(2023, 7, 21));
        assert_eq!(fecha_cabecera(0, 1, 1), f(2000, 1, 1));
        assert_eq!(fecha_cabecera(99, 12, 31), f(1999, 12, 31));
        assert_eq!(fecha_cabecera(95, 6, 1), f(1995, 6, 1));
    }

    #[test]
    fn anio_desde_1900_de_dbase() {
        assert_eq!(fecha_cabecera(123, 7, 21), f(2023, 7, 21));
        assert_eq!(fecha_cabecera(100, 1, 1), f(2000, 1, 1));
    }

    #[test]
    fn fecha_vacia_o_invalida() {
        assert_eq!(fecha_cabecera(0, 0, 0), None);
        assert_eq!(fecha_cabecera(23, 13, 1), None);
    }
}
