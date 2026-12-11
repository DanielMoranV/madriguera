//! Fuentes de datos: varias carpetas o bases de datos abiertas a la vez.
//!
//! Una **fuente** es una carpeta con tablas (y, opcionalmente, un DBC) con un
//! nombre propio. Las tablas se identifican como `fuente.tabla`, de modo que
//! dos sistemas pueden tener archivos con el mismo nombre sin confundirse: la
//! carpeta de origen forma parte de la identidad de la tabla.
//!
//! ```toml
//! [fuentes.ventas]
//! ruta = '\\servidor\datos\ventas'     # o /mnt/datos/ventas
//!
//! [fuentes.ventas_prueba]
//! ruta = "/mnt/datos/pruebas/ventas"
//! modo = "escritura"
//! prueba_de = "ventas"                 # se rechaza si resuelve a la misma carpeta
//! codepage = "cp1252"                  # para tablas sin marca de codepage
//!
//! [[relacion]]                          # relaciones que no están en un DBC
//! nombre = "cliente_pedidos"
//! padre = "ventas.clientes.ID_CLI"      # fuente.tabla.campo
//! hija = "ventas.pedidos.ID_CLI"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::codepage::Codepage;
use crate::dbf::{OpcionesApertura, Tabla};
use crate::error::{Error, Resultado};
use crate::es::resolver_nombre;
use crate::escritura::Escritor;

/// Permiso de una fuente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modo {
    #[default]
    Lectura,
    Escritura,
}

/// Definición de una fuente tal como aparece en el archivo de configuración.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefinicionFuente {
    /// Carpeta de las tablas: local, UNC (`\\servidor\recurso\...`) o montaje.
    pub ruta: PathBuf,
    #[serde(default)]
    pub modo: Modo,
    /// Nombre de la fuente de producción de la que esta es copia de pruebas.
    pub prueba_de: Option<String>,
    /// Codepage para tablas sin marca en la cabecera.
    pub codepage: Option<String>,
}

/// Relación declarada en la configuración (`[[relacion]]`): para las que no
/// están en un DBC, como las que unen dos sistemas.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefinicionRelacion {
    pub nombre: String,
    /// `fuente.tabla.clave` del padre: la clave es un campo o una expresión
    /// de VFP sobre los campos (`PADL(ALLTRIM(CODIGO),10,"0")`).
    pub padre: String,
    /// `fuente.tabla.clave` de la hija.
    pub hija: String,
}

/// Archivo de configuración completo.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Configuracion {
    #[serde(default)]
    pub fuentes: BTreeMap<String, DefinicionFuente>,
    #[serde(default, rename = "relacion")]
    pub relaciones: Vec<DefinicionRelacion>,
}

/// Separa `fuente.tabla.campo`.
pub(crate) fn partir_extremo(texto: &str) -> Option<(&str, &str, &str)> {
    let mut p = texto.splitn(3, '.');
    let (f, t, c) = (p.next()?, p.next()?, p.next()?);
    // La clave puede ser una expresión de VFP (`PADL(ALLTRIM(X),10,"0")`).
    if f.trim().is_empty() || t.trim().is_empty() || c.trim().is_empty() {
        return None;
    }
    Some((f.trim(), t.trim(), c.trim()))
}

fn identificador(nombre: &str) -> bool {
    !nombre.is_empty()
        && nombre
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl Configuracion {
    /// Interpreta y valida un texto TOML. Las rutas relativas se resuelven
    /// respecto a `base`.
    pub fn desde_toml(texto: &str, base: &Path) -> Resultado<Self> {
        let mut cfg: Configuracion =
            toml::from_str(texto).map_err(|e| Error::Configuracion(e.to_string()))?;
        for def in cfg.fuentes.values_mut() {
            if def.ruta.is_relative() {
                def.ruta = base.join(&def.ruta);
            }
        }
        cfg.validar()?;
        Ok(cfg)
    }

    /// Lee y valida un archivo de configuración.
    pub fn cargar(ruta: impl AsRef<Path>) -> Resultado<Self> {
        let ruta = ruta.as_ref();
        let texto = std::fs::read_to_string(ruta).map_err(|e| Error::de_es(ruta, e))?;
        let base = ruta.parent().unwrap_or_else(|| Path::new("."));
        Self::desde_toml(&texto, base)
    }

    /// Reglas de seguridad aprendidas en producción:
    ///
    /// - los nombres de fuente son identificadores simples;
    /// - una fuente con escritura debe declararse como copia de pruebas de otra
    ///   (`prueba_de`), y la escritura sobre producción no se permite;
    /// - una fuente de pruebas no puede resolver a la misma carpeta que su
    ///   fuente de producción.
    pub fn validar(&self) -> Resultado<()> {
        for (nombre, def) in &self.fuentes {
            if !identificador(nombre) {
                return Err(Error::Configuracion(format!(
                    "nombre de fuente inválido {nombre:?}: usar letras, dígitos, '_' o '-'"
                )));
            }
            if let Some(cp) = &def.codepage {
                cp.parse::<Codepage>()?;
            }
            if def.modo == Modo::Escritura && def.prueba_de.is_none() {
                return Err(Error::Configuracion(format!(
                    "la fuente {nombre} tiene modo escritura pero no declara prueba_de; \
                     solo se permite escribir en copias de pruebas"
                )));
            }
            if let Some(original) = &def.prueba_de {
                let Some(def_original) = self.fuentes.get(original) else {
                    return Err(Error::Configuracion(format!(
                        "la fuente {nombre} es prueba_de {original:?}, que no existe"
                    )));
                };
                if original == nombre {
                    return Err(Error::Configuracion(format!(
                        "la fuente {nombre} no puede ser prueba de sí misma"
                    )));
                }
                if misma_carpeta(&def.ruta, &def_original.ruta) {
                    return Err(Error::Configuracion(format!(
                        "la fuente de pruebas {nombre} y la de producción {original} \
                         apuntan a la misma carpeta"
                    )));
                }
            }
        }
        let mut nombres = std::collections::HashSet::new();
        for r in &self.relaciones {
            if !identificador(&r.nombre) {
                return Err(Error::Configuracion(format!(
                    "nombre de relación inválido {:?}: usar letras, dígitos, '_' o '-'",
                    r.nombre
                )));
            }
            if !nombres.insert(r.nombre.to_ascii_lowercase()) {
                return Err(Error::Configuracion(format!(
                    "la relación {} está declarada dos veces",
                    r.nombre
                )));
            }
            for extremo in [&r.padre, &r.hija] {
                let Some((fuente, _, _)) = partir_extremo(extremo) else {
                    return Err(Error::Configuracion(format!(
                        "relación {}: {extremo:?} no es fuente.tabla.campo",
                        r.nombre
                    )));
                };
                if !self.fuentes.contains_key(fuente) {
                    return Err(Error::Configuracion(format!(
                        "relación {}: no existe la fuente {fuente:?}",
                        r.nombre
                    )));
                }
            }
        }
        Ok(())
    }

    /// Fuente por nombre.
    pub fn fuente(&self, nombre: &str) -> Resultado<Fuente<'_>> {
        let (nombre, def) = self
            .fuentes
            .get_key_value(nombre)
            .ok_or_else(|| Error::Configuracion(format!("no existe la fuente {nombre:?}")))?;
        Ok(Fuente { nombre, def })
    }

    pub fn fuentes(&self) -> impl Iterator<Item = Fuente<'_>> {
        self.fuentes
            .iter()
            .map(|(nombre, def)| Fuente { nombre, def })
    }

    /// Abre una tabla por nombre calificado `fuente.tabla`.
    pub fn abrir(&self, calificado: &str) -> Resultado<Tabla> {
        let (fuente, tabla) = calificado.split_once('.').ok_or_else(|| {
            Error::Configuracion(format!(
                "{calificado:?} no es un nombre calificado (fuente.tabla)"
            ))
        })?;
        self.fuente(fuente)?.abrir(tabla)
    }

    /// Abre para escribir una tabla por nombre calificado `fuente.tabla`.
    pub fn abrir_escritura(&self, calificado: &str) -> Resultado<Escritor> {
        let (fuente, tabla) = calificado.split_once('.').ok_or_else(|| {
            Error::Configuracion(format!(
                "{calificado:?} no es un nombre calificado (fuente.tabla)"
            ))
        })?;
        self.fuente(fuente)?.abrir_escritura(tabla)
    }
}

/// Una fuente configurada.
#[derive(Debug, Clone, Copy)]
pub struct Fuente<'a> {
    pub nombre: &'a str,
    pub def: &'a DefinicionFuente,
}

impl Fuente<'_> {
    pub fn carpeta(&self) -> &Path {
        &self.def.ruta
    }

    /// Opciones de apertura con la codepage por omisión de la fuente.
    pub fn opciones(&self) -> OpcionesApertura {
        let mut o = OpcionesApertura::default();
        if let Some(cp) = self.def.codepage.as_deref().and_then(|c| c.parse().ok()) {
            o.codepage_por_omision = cp;
        }
        o
    }

    /// Nombres de las tablas (`.dbf`) de la carpeta, sin extensión, ordenados.
    pub fn tablas(&self) -> Resultado<Vec<String>> {
        let carpeta = self.carpeta();
        let entradas = std::fs::read_dir(carpeta).map_err(|e| Error::de_es(carpeta, e))?;
        let mut nombres = Vec::new();
        for entrada in entradas {
            let entrada = entrada.map_err(|e| Error::de_es(carpeta, e))?;
            let ruta = entrada.path();
            let es_dbf = ruta
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dbf"));
            if es_dbf && ruta.is_file() {
                if let Some(base) = ruta.file_stem().and_then(|s| s.to_str()) {
                    nombres.push(base.to_string());
                }
            }
        }
        nombres.sort_by_key(|n| n.to_ascii_lowercase());
        Ok(nombres)
    }

    /// Ruta de una tabla por nombre, con o sin extensión, sin distinguir
    /// mayúsculas.
    pub fn ruta_tabla(&self, tabla: &str) -> Resultado<PathBuf> {
        let archivo = if tabla.to_ascii_lowercase().ends_with(".dbf") {
            tabla.to_string()
        } else {
            format!("{tabla}.dbf")
        };
        resolver_nombre(self.carpeta(), &archivo)?.ok_or_else(|| Error::NoEncontrado {
            carpeta: self.carpeta().to_path_buf(),
            nombre: archivo,
        })
    }

    pub fn abrir(&self, tabla: &str) -> Resultado<Tabla> {
        Tabla::abrir_con(self.ruta_tabla(tabla)?, self.opciones())
    }

    /// Abre una tabla para escribir. Solo en fuentes con `modo = "escritura"`,
    /// que la validación de la configuración obliga a ser copias de pruebas.
    pub fn abrir_escritura(&self, tabla: &str) -> Resultado<Escritor> {
        if self.def.modo != Modo::Escritura {
            return Err(Error::Configuracion(format!(
                "la fuente {} es de solo lectura; para escribir, declararla con \
                 modo = \"escritura\" y prueba_de",
                self.nombre
            )));
        }
        if self.def.prueba_de.is_none() {
            return Err(Error::Configuracion(format!(
                "la fuente {} no declara prueba_de",
                self.nombre
            )));
        }
        Escritor::abrir(&self.ruta_tabla(tabla)?, self.opciones())
    }
}

fn misma_carpeta(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        // Si alguna no existe todavía, se comparan las rutas tal cual,
        // sin distinguir mayúsculas ni separadores.
        _ => normalizar(a) == normalizar(b),
    }
}

fn normalizar(p: &Path) -> String {
    p.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}
