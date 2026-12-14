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
//! [fuentes.ventas_escritura]            # escribir en producción: lista cerrada
//! ruta = '\\servidor\datos\ventas'
//! modo = "produccion"
//! auditoria = "auditoria-ventas.jsonl"  # obligatoria
//! [fuentes.ventas_escritura.permisos]
//! pedidos = ["agregar", "cambiar"]      # tabla = operaciones permitidas
//!
//! [[relacion]]                          # relaciones que no están en un DBC
//! nombre = "cliente_pedidos"
//! padre = "ventas.clientes.ID_CLI"      # fuente.tabla.campo
//! hija = "ventas.pedidos.ID_CLI"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::auditoria::Auditoria;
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
    /// Copia de pruebas de otra fuente (`prueba_de`): se escribe libremente,
    /// o solo lo que diga `permisos` si se declara.
    Escritura,
    /// Producción: solo las tablas y operaciones de `permisos`, y cada
    /// escritura se anota en `auditoria`.
    Produccion,
}

impl Modo {
    pub fn nombre(self) -> &'static str {
        match self {
            Modo::Lectura => "lectura",
            Modo::Escritura => "escritura",
            Modo::Produccion => "produccion",
        }
    }
}

/// Operación de escritura, tal como se nombra en `permisos`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operacion {
    Agregar,
    Cambiar,
    Borrar,
    Recuperar,
}

impl Operacion {
    pub const TODAS: [Operacion; 4] = [
        Operacion::Agregar,
        Operacion::Cambiar,
        Operacion::Borrar,
        Operacion::Recuperar,
    ];

    pub fn nombre(self) -> &'static str {
        match self {
            Operacion::Agregar => "agregar",
            Operacion::Cambiar => "cambiar",
            Operacion::Borrar => "borrar",
            Operacion::Recuperar => "recuperar",
        }
    }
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
    /// Tablas (sin extensión) que se pueden escribir y con qué operaciones.
    /// Obligatorio en `produccion`; opcional en `escritura`.
    #[serde(default)]
    pub permisos: BTreeMap<String, Vec<Operacion>>,
    /// Archivo JSONL donde el motor anota cada escritura. Obligatorio en
    /// `produccion`.
    pub auditoria: Option<PathBuf>,
}

impl DefinicionFuente {
    /// Si la fuente limita qué se escribe (`produccion`, o `permisos`
    /// declarados).
    pub fn restringida(&self) -> bool {
        self.modo == Modo::Produccion || !self.permisos.is_empty()
    }

    /// Operaciones permitidas en una tabla (por nombre de archivo, con o sin
    /// extensión, sin distinguir mayúsculas), o `None` si no figura.
    pub fn operaciones(&self, tabla: &str) -> Option<&[Operacion]> {
        let clave = clave_tabla(tabla);
        self.permisos
            .iter()
            .find(|(t, _)| clave_tabla(t) == clave)
            .map(|(_, ops)| ops.as_slice())
    }
}

/// Nombre de tabla para comparar: sin carpeta ni `.dbf`, en minúsculas.
fn clave_tabla(tabla: &str) -> String {
    let nombre = Path::new(tabla)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| tabla.to_string())
        .to_ascii_lowercase();
    nombre
        .strip_suffix(".dbf")
        .map(str::to_string)
        .unwrap_or(nombre)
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
            if let Some(a) = def.auditoria.as_mut().filter(|a| a.is_relative()) {
                *a = base.join(&*a);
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
            match def.modo {
                Modo::Lectura if !def.permisos.is_empty() || def.auditoria.is_some() => {
                    return Err(Error::Configuracion(format!(
                        "la fuente {nombre} es de lectura: permisos y auditoria solo \
                         tienen sentido en modo escritura o produccion"
                    )));
                }
                Modo::Produccion => {
                    if def.prueba_de.is_some() {
                        return Err(Error::Configuracion(format!(
                            "la fuente {nombre} es de producción: no puede ser prueba_de \
                             otra (las copias de pruebas usan modo = \"escritura\")"
                        )));
                    }
                    if def.permisos.is_empty() {
                        return Err(Error::Configuracion(format!(
                            "la fuente de producción {nombre} no declara permisos: \
                             hay que listar cada tabla con sus operaciones"
                        )));
                    }
                    if def.auditoria.is_none() {
                        return Err(Error::Configuracion(format!(
                            "la fuente de producción {nombre} no declara auditoria: \
                             toda escritura en producción se anota"
                        )));
                    }
                }
                _ => {}
            }
            for (tabla, ops) in &def.permisos {
                if ops.is_empty() {
                    return Err(Error::Configuracion(format!(
                        "la fuente {nombre}: la tabla {tabla} no tiene operaciones; \
                         quitarla de permisos si no se escribe"
                    )));
                }
                if def
                    .permisos
                    .keys()
                    .filter(|t| clave_tabla(t) == clave_tabla(tabla))
                    .count()
                    > 1
                {
                    return Err(Error::Configuracion(format!(
                        "la fuente {nombre}: la tabla {tabla} está dos veces en permisos"
                    )));
                }
            }
            if def.modo == Modo::Escritura {
                if let Some((otra, _)) = self
                    .fuentes
                    .iter()
                    .find(|(_, d)| d.modo == Modo::Produccion && misma_carpeta(&def.ruta, &d.ruta))
                {
                    return Err(Error::Configuracion(format!(
                        "la fuente de pruebas {nombre} apunta a la misma carpeta que la \
                         de producción {otra}"
                    )));
                }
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

    /// Abre una tabla para escribir:
    ///
    /// - en una copia de pruebas (`modo = "escritura"` con `prueba_de`);
    /// - en una fuente de producción (`modo = "produccion"`), solo si la
    ///   tabla está en `permisos`.
    ///
    /// Si la fuente declara `permisos`, las operaciones que no figuren (y las
    /// cascadas del RI hacia tablas sin ese permiso) quedan bloqueadas. Si
    /// declara `auditoria`, el escritor anota en ella cada escritura hecha.
    pub fn abrir_escritura(&self, tabla: &str) -> Resultado<Escritor> {
        match self.def.modo {
            Modo::Lectura => {
                return Err(Error::Configuracion(format!(
                    "la fuente {} es de solo lectura; para escribir, declararla con \
                     modo = \"escritura\" y prueba_de (copia de pruebas) o \
                     modo = \"produccion\" con permisos",
                    self.nombre
                )));
            }
            Modo::Escritura if self.def.prueba_de.is_none() => {
                return Err(Error::Configuracion(format!(
                    "la fuente {} no declara prueba_de",
                    self.nombre
                )));
            }
            Modo::Produccion if self.def.auditoria.is_none() => {
                return Err(Error::Configuracion(format!(
                    "la fuente de producción {} no declara auditoria",
                    self.nombre
                )));
            }
            _ => {}
        }
        let ruta = self.ruta_tabla(tabla)?;
        let mut e = if self.def.restringida() {
            let Some(ops) = self.def.operaciones(&ruta.to_string_lossy()) else {
                return Err(Error::EscrituraNoPermitida {
                    tabla: ruta.clone(),
                    motivo: format!(
                        "la tabla no está en los permisos de la fuente {} ({})",
                        self.nombre,
                        self.def.modo.nombre()
                    ),
                });
            };
            let mut e = Escritor::abrir(&ruta, self.opciones())?;
            let def = self.def;
            e.restringir(self.nombre, ops, |hija, op| {
                def.operaciones(&hija.to_string_lossy())
                    .is_some_and(|o| o.contains(&op))
            });
            e
        } else {
            Escritor::abrir(&ruta, self.opciones())?
        };
        if let Some(a) = &self.def.auditoria {
            e.auditar_en(Auditoria::nueva(a), format!("{}.{}", self.nombre, tabla));
        }
        Ok(e)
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
