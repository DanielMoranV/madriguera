//! Contenedor de base de datos (DBC), lectura mínima.
//!
//! Un `.dbc` es una tabla DBF con un objeto por fila (base de datos, tablas,
//! campos, índices, relaciones) y sus propiedades en un memo binario del
//! `.dct`. Aquí solo se leen las propiedades que importan para escribir sin
//! romper lo que VFP haría por su cuenta: triggers y reglas de validación.
//!
//! Formato del blob `PROPERTY`, comprobado con los DBC de Sisclin y Sislab:
//! una secuencia de propiedades, cada una con
//!
//! ```text
//! 0..3   longitud total de la propiedad, incluidos estos 4 bytes (u32 LE)
//! 4..5   0x0001
//! 6      identificador de la propiedad
//! 7..    valor; los textos terminan en 0x00
//! ```

use std::path::{Path, PathBuf};

use crate::dbf::{Tabla, Valor};
use crate::error::{Error, Resultado};
use crate::es::resolver_nombre;

/// Identificadores de propiedad conocidos.
pub mod propiedad {
    /// Ruta del archivo de la tabla.
    pub const RUTA: u8 = 1;
    /// Presente en toda tabla (valor 0x01).
    pub const MARCA_TABLA: u8 = 2;
    pub const COMENTARIO: u8 = 7;
    /// Regla de validación (de campo o de registro).
    pub const REGLA: u8 = 9;
    pub const TEXTO_REGLA: u8 = 10;
    pub const VALOR_POR_OMISION: u8 = 11;
    pub const TRIGGER_INSERT: u8 = 14;
    pub const TRIGGER_UPDATE: u8 = 15;
    pub const TRIGGER_DELETE: u8 = 16;
    /// En una relación: tag de la tabla hija (la que contiene la relación).
    pub const TAG_HIJA: u8 = 13;
    /// En una relación: nombre de la tabla padre en el DBC.
    pub const TABLA_PADRE: u8 = 18;
    /// En una relación: tag de la tabla padre.
    pub const TAG_PADRE: u8 = 19;
    pub const CLAVE_PRIMARIA: u8 = 20;
    pub const MASCARA: u8 = 54;
    pub const FORMATO: u8 = 55;
    pub const TITULO: u8 = 56;
}

/// Un objeto del DBC.
#[derive(Debug, Clone)]
pub struct Objeto {
    pub id: u32,
    pub padre: u32,
    /// `Database`, `Table`, `Field`, `Index`, `Relation`, `View`...
    pub tipo: String,
    pub nombre: String,
    pub propiedades: Vec<(u8, Vec<u8>)>,
    /// Columna `RIINFO`: en una relación, la regla de integridad referencial
    /// del asistente para update, delete e insert (`C`ascade, `R`estrict,
    /// `I`gnore). Solo la usa el asistente para generar el código.
    pub riinfo: String,
}

/// Relación persistente del DBC (objeto `Relation`). El objeto cuelga de la
/// tabla hija.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelacionDbc {
    /// Nombres de las tablas en el DBC.
    pub hija: String,
    pub tag_hija: String,
    pub padre: String,
    pub tag_padre: String,
    pub riinfo: String,
}

impl Objeto {
    /// Valor crudo de una propiedad.
    pub fn propiedad(&self, id: u8) -> Option<&[u8]> {
        self.propiedades
            .iter()
            .find(|(p, _)| *p == id)
            .map(|(_, v)| v.as_slice())
    }

    /// Valor de una propiedad de texto, sin el 0x00 final. Vacío es `None`.
    pub fn texto(&self, id: u8) -> Option<String> {
        let v = self.propiedad(id)?;
        let fin = v.iter().position(|&b| b == 0).unwrap_or(v.len());
        let t = String::from_utf8_lossy(&v[..fin]).trim().to_string();
        (!t.is_empty()).then_some(t)
    }
}

/// DBC abierto y leído completo (son archivos pequeños).
#[derive(Debug)]
pub struct Dbc {
    ruta: PathBuf,
    objetos: Vec<Objeto>,
    /// Código de los procedimientos almacenados (`StoredProceduresSource`).
    procedimientos: Option<String>,
}

impl Dbc {
    /// Abre el DBC al que pertenece `tabla`, según la ruta de su cabecera.
    /// `None` si la tabla es libre.
    pub fn de_tabla(tabla: &Tabla) -> Resultado<Option<Self>> {
        let Some(enlace) = &tabla.cabecera().dbc else {
            return Ok(None);
        };
        let carpeta = tabla.ruta().parent().unwrap_or_else(|| Path::new("."));
        let ruta = resolver_enlace(carpeta, enlace)?;
        Self::abrir(ruta).map(Some)
    }

    pub fn abrir(ruta: impl AsRef<Path>) -> Resultado<Self> {
        let ruta = ruta.as_ref().to_path_buf();
        let tabla = Tabla::abrir(&ruta)?;
        let mut objetos = Vec::new();
        let mut procedimientos = None;
        let mut error = None;
        tabla.recorrer_crudo(&mut |numero, bytes| {
            if bytes[0] == crate::dbf::BANDERA_BORRADO {
                return Ok(crate::Control::Seguir);
            }
            let reg = tabla.decodificar(numero, bytes)?;
            let entero = |n: &str| match reg.valor(n) {
                Some(Valor::Entero(i)) => u32::try_from(*i).unwrap_or(0),
                _ => 0,
            };
            let texto = |n: &str| match reg.valor(n) {
                Some(Valor::Texto(t)) => t.trim().to_string(),
                _ => String::new(),
            };
            let propiedades = match tabla.memo_crudo(bytes, "PROPERTY")? {
                Some(blob) => match interpretar_propiedades(&blob) {
                    Ok(p) => p,
                    Err(m) => {
                        error = Some(format!("objeto {numero}: {m}"));
                        return Ok(crate::Control::Parar);
                    }
                },
                None => Vec::new(),
            };
            if texto("OBJECTNAME").eq_ignore_ascii_case("StoredProceduresSource") {
                if let Some(codigo) = tabla.memo_crudo(bytes, "CODE")? {
                    procedimientos = Some(tabla.codepage().decodificar(&codigo));
                }
            }
            objetos.push(Objeto {
                id: entero("OBJECTID"),
                padre: entero("PARENTID"),
                tipo: texto("OBJECTTYPE"),
                nombre: texto("OBJECTNAME"),
                propiedades,
                riinfo: texto("RIINFO"),
            });
            Ok(crate::Control::Seguir)
        })?;
        if let Some(motivo) = error {
            return Err(Error::CabeceraInvalida { ruta, motivo });
        }
        Ok(Self {
            ruta,
            objetos,
            procedimientos,
        })
    }

    pub fn ruta(&self) -> &Path {
        &self.ruta
    }

    pub fn objetos(&self) -> &[Objeto] {
        &self.objetos
    }

    /// Código fuente de los procedimientos almacenados, si hay.
    pub fn procedimientos(&self) -> Option<&str> {
        self.procedimientos.as_deref()
    }

    /// La tabla cuyo archivo se llama `archivo` (sin distinguir mayúsculas;
    /// se compara solo el nombre, no la carpeta).
    pub fn tabla_por_archivo(&self, archivo: &str) -> Option<&Objeto> {
        self.objetos.iter().find(|o| {
            o.tipo.eq_ignore_ascii_case("Table")
                && o.texto(propiedad::RUTA)
                    .is_some_and(|r| nombre_final(&r).eq_ignore_ascii_case(archivo))
        })
    }

    /// Archivo de la tabla `nombre` del DBC (por su nombre en el DBC, sin
    /// distinguir mayúsculas), resuelto desde la carpeta del DBC.
    pub fn ruta_tabla(&self, nombre: &str) -> Resultado<PathBuf> {
        let objeto = self
            .objetos
            .iter()
            .find(|o| o.tipo.eq_ignore_ascii_case("Table") && o.nombre.eq_ignore_ascii_case(nombre))
            .ok_or_else(|| Error::NoEncontrado {
                carpeta: self.ruta.clone(),
                nombre: nombre.to_string(),
            })?;
        let ruta = objeto
            .texto(propiedad::RUTA)
            .unwrap_or_else(|| format!("{nombre}.dbf"));
        let carpeta = self.ruta.parent().unwrap_or_else(|| Path::new("."));
        resolver_enlace(carpeta, &ruta)
    }

    /// Relaciones persistentes (objetos `Relation`). Se omiten las que no
    /// traen las tres propiedades o cuelgan de un objeto que no es tabla.
    pub fn relaciones(&self) -> Vec<RelacionDbc> {
        self.objetos
            .iter()
            .filter(|o| o.tipo.eq_ignore_ascii_case("Relation"))
            .filter_map(|o| {
                let hija = self
                    .objetos
                    .iter()
                    .find(|t| t.id == o.padre && t.tipo.eq_ignore_ascii_case("Table"))?;
                Some(RelacionDbc {
                    hija: hija.nombre.clone(),
                    tag_hija: o.texto(propiedad::TAG_HIJA)?,
                    padre: o.texto(propiedad::TABLA_PADRE)?,
                    tag_padre: o.texto(propiedad::TAG_PADRE)?,
                    riinfo: o.riinfo.clone(),
                })
            })
            .collect()
    }

    /// Campos de una tabla del DBC.
    pub fn campos(&self, tabla: &Objeto) -> impl Iterator<Item = &Objeto> {
        let id = tabla.id;
        self.objetos
            .iter()
            .filter(move |o| o.padre == id && o.tipo.eq_ignore_ascii_case("Field"))
    }
}

/// Último componente de una ruta escrita en Windows o en Unix.
fn nombre_final(ruta: &str) -> &str {
    ruta.rsplit(['\\', '/']).next().unwrap_or(ruta)
}

/// Resuelve la ruta relativa del DBC que guarda la cabecera de la tabla
/// (p. ej. `data.dbc` o `..\datos\data.dbc`) sin distinguir mayúsculas.
fn resolver_enlace(carpeta: &Path, enlace: &str) -> Resultado<PathBuf> {
    let mut actual = carpeta.to_path_buf();
    let partes: Vec<&str> = enlace
        .split(['\\', '/'])
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    for (i, parte) in partes.iter().enumerate() {
        if *parte == ".." {
            actual = actual
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| actual.join(".."));
            continue;
        }
        if i == 0 && parte.ends_with(':') {
            // Unidad de Windows (C:): ruta absoluta de otra máquina.
            return Err(Error::NoEncontrado {
                carpeta: carpeta.to_path_buf(),
                nombre: enlace.to_string(),
            });
        }
        actual = resolver_nombre(&actual, parte)?.ok_or_else(|| Error::NoEncontrado {
            carpeta: actual.clone(),
            nombre: parte.to_string(),
        })?;
    }
    Ok(actual)
}

/// Separa el blob `PROPERTY` en pares (id, valor).
pub fn interpretar_propiedades(blob: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, String> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < blob.len() {
        let Some(cab) = blob.get(i..i + 7) else {
            return Err(format!("propiedad incompleta en el byte {i}"));
        };
        let largo = u32::from_le_bytes([cab[0], cab[1], cab[2], cab[3]]) as usize;
        if largo < 7 || i + largo > blob.len() {
            return Err(format!(
                "longitud de propiedad {largo} inválida en el byte {i}"
            ));
        }
        v.push((cab[6], blob[i + 7..i + largo].to_vec()));
        i += largo;
    }
    Ok(v)
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn prop(id: u8, valor: &[u8]) -> Vec<u8> {
        let mut v = ((7 + valor.len()) as u32).to_le_bytes().to_vec();
        v.extend_from_slice(&[1, 0, id]);
        v.extend_from_slice(valor);
        v
    }

    #[test]
    fn propiedades_como_en_sisclin() {
        // Blob real de sc0011 (sin el comentario).
        let mut blob = prop(2, &[1]);
        blob.extend(prop(1, b"sc0011.dbf\0"));
        blob.extend(prop(16, b"__ri_delete_sc0011()\0"));
        blob.extend(prop(15, b"__ri_update_sc0011()\0"));
        assert_eq!(&blob[..8], &[0x08, 0, 0, 0, 1, 0, 2, 1]);
        let p = interpretar_propiedades(&blob).unwrap();
        let o = Objeto {
            id: 1,
            padre: 0,
            tipo: "Table".into(),
            nombre: "sc0011".into(),
            propiedades: p,
            riinfo: String::new(),
        };
        assert_eq!(o.texto(propiedad::RUTA).as_deref(), Some("sc0011.dbf"));
        assert_eq!(
            o.texto(propiedad::TRIGGER_UPDATE).as_deref(),
            Some("__ri_update_sc0011()")
        );
        assert!(o.propiedad(propiedad::REGLA).is_none());
    }

    #[test]
    fn blob_danado() {
        assert!(interpretar_propiedades(&[9, 0, 0, 0, 1, 0, 1]).is_err());
        assert!(interpretar_propiedades(&[3, 0, 0, 0, 1, 0, 1]).is_err());
        assert!(interpretar_propiedades(&[]).unwrap().is_empty());
    }

    #[test]
    fn nombres() {
        assert_eq!(nombre_final(r"..\datos\SC0011.DBF"), "SC0011.DBF");
        assert_eq!(nombre_final("sc0011.dbf"), "sc0011.dbf");
    }
}
