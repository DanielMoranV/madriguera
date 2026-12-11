//! Relaciones entre tablas: de dónde salen y cómo se navegan.
//!
//! Tres orígenes, en este orden:
//!
//! - **DBC:** los objetos `Relation` del contenedor de la fuente
//!   ([`Dbc::relaciones`]). Unen dos tags.
//! - **Código RI:** las cascadas que el asistente de integridad referencial
//!   de VFP dejó en los procedimientos almacenados ([`crate::ri`]). En Sisclin
//!   son las relaciones de verdad: no todas tienen objeto `Relation`
//!   (`docs/LECCIONES.md`, 27).
//! - **Declaradas:** `[[relacion]]` en la configuración, con nombres de campo
//!   y fuentes distintas si hace falta (los vínculos entre sistemas no están
//!   en ningún DBC).
//!
//! Una relación declarada sobre una fuente de producción vale también desde
//! su copia de pruebas: navegando desde la copia, el extremo de producción se
//! lee en la copia, y el de otra fuente en la copia de pruebas de esa fuente
//! si tiene exactamente una. Desde producción nunca se lee una copia.
//!
//! Navegar busca con la semántica de los índices de VFP ([`Tabla::buscar`],
//! con el índice si lo hay): la clave del registro de partida (un campo o la
//! expresión de un tag) se busca igual en la otra tabla, sin los espacios
//! finales de un texto. Los registros borrados no cuentan.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::dbc::Dbc;
use crate::dbf::{Tabla, Valor};
use crate::error::{Error, Resultado};
use crate::expr::{Contexto, Expresion, V};
use crate::fuentes::{partir_extremo, Configuracion, Fuente};
use crate::indice::{Busqueda, Criterio, ModoBusqueda, Sobre, Via};

/// Un lado de una relación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extremo {
    pub fuente: String,
    /// Nombre del archivo, sin extensión.
    pub tabla: String,
    /// Expresión de la clave: un campo, o la expresión del tag.
    pub clave: String,
    /// Tag por el que se busca, si lo da el DBC o el código RI.
    pub tag: Option<String>,
}

impl Extremo {
    /// `fuente.tabla`.
    pub fn calificado(&self) -> String {
        format!("{}.{}", self.fuente, self.tabla)
    }

    fn es(&self, fuente: &str, tabla: &str) -> bool {
        self.fuente == fuente && self.tabla.eq_ignore_ascii_case(tabla)
    }
}

impl fmt::Display for Extremo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}({})", self.fuente, self.tabla, self.clave)
    }
}

/// De dónde sale una relación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origen {
    /// Objeto `Relation` del DBC, con su columna `RIINFO`.
    Dbc { riinfo: String },
    /// Cascada del código del asistente RI.
    Ri,
    /// `[[relacion]]` de la configuración.
    Declarada,
}

impl Origen {
    pub fn nombre(&self) -> &'static str {
        match self {
            Origen::Dbc { .. } => "dbc",
            Origen::Ri => "ri",
            Origen::Declarada => "declarada",
        }
    }
}

/// Una relación de uno (padre) a muchos (hijos).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relacion {
    pub nombre: String,
    pub padre: Extremo,
    pub hija: Extremo,
    pub origen: Origen,
}

/// Hacia dónde se navega.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direccion {
    /// Del padre a sus hijos.
    Hijos,
    /// De la hija a su padre.
    Padre,
}

/// Registros relacionados con uno, por una relación.
#[derive(Debug, Clone)]
pub struct Relacionados {
    pub relacion: Relacion,
    /// Tabla donde se buscó (`fuente.tabla`).
    pub tabla: String,
    /// Clave del registro de partida.
    pub clave: Valor,
    /// Registros vivos encontrados.
    pub busqueda: Busqueda,
}

/// Resultado de comprobar una relación contra los datos.
#[derive(Debug, Clone)]
pub struct Comprobacion {
    pub relacion: Relacion,
    /// Hijos vivos con clave.
    pub hijos: u64,
    /// Hijos vivos con la clave en blanco (no se buscan).
    pub sin_clave: u64,
    /// Hijos vivos cuya clave no tiene padre vivo.
    pub sin_padre: u64,
    /// Algunos huérfanos: número de registro y clave.
    pub ejemplos: Vec<(u32, String)>,
}

impl Comprobacion {
    pub fn correcta(&self) -> bool {
        self.sin_padre == 0
    }
}

const MAX_EJEMPLOS: usize = 10;

impl Configuracion {
    /// Relaciones en las que participa alguna tabla de `fuente`: las de sus
    /// DBC, las del código RI y las declaradas.
    pub fn relaciones(&self, fuente: &str) -> Resultado<Vec<Relacion>> {
        let f = self.fuente(fuente)?;
        let mut v = de_dbc(&f)?;
        for d in &self.relaciones {
            if let Some(r) = self.declarada(d, &f) {
                v.push(r);
            }
        }
        Ok(v)
    }

    /// Relaciones en las que `fuente.tabla` es padre o hija.
    pub fn relaciones_de(&self, calificado: &str) -> Resultado<Vec<Relacion>> {
        let (fuente, tabla) = partir(calificado)?;
        Ok(self
            .relaciones(fuente)?
            .into_iter()
            .filter(|r| r.padre.es(fuente, tabla) || r.hija.es(fuente, tabla))
            .collect())
    }

    /// Registros relacionados con el registro `numero` de `fuente.tabla`: sus
    /// hijos o su padre, por la relación `relacion` o por todas las que
    /// sirvan.
    pub fn relacionados(
        &self,
        calificado: &str,
        numero: u32,
        direccion: Direccion,
        relacion: Option<&str>,
    ) -> Resultado<Vec<Relacionados>> {
        let (fuente, tabla) = partir(calificado)?;
        let todas = self.relaciones(fuente)?;
        let sirve = |r: &Relacion| match direccion {
            Direccion::Hijos => r.padre.es(fuente, tabla),
            Direccion::Padre => r.hija.es(fuente, tabla),
        };
        let elegidas: Vec<Relacion> = match relacion {
            Some(n) => {
                let r = todas
                    .into_iter()
                    .find(|r| r.nombre.eq_ignore_ascii_case(n))
                    .ok_or_else(|| {
                        Error::Relacion(format!("no existe la relación {n} en la fuente {fuente}"))
                    })?;
                if !sirve(&r) {
                    let lado = match direccion {
                        Direccion::Hijos => "padre",
                        Direccion::Padre => "hija",
                    };
                    return Err(Error::Relacion(format!(
                        "en la relación {} la tabla {calificado} no es la {lado}",
                        r.nombre
                    )));
                }
                vec![r]
            }
            None => todas.into_iter().filter(sirve).collect(),
        };
        let mut origen_tabla: Option<Tabla> = None;
        let mut v = Vec::new();
        for r in elegidas {
            let (desde, hacia) = match direccion {
                Direccion::Hijos => (&r.padre, &r.hija),
                Direccion::Padre => (&r.hija, &r.padre),
            };
            if origen_tabla.is_none() {
                origen_tabla = Some(self.abrir(&desde.calificado())?);
            }
            let t = origen_tabla.as_ref().expect("abierta");
            let clave = clave_de_registro(t, desde, numero)?;
            let destino = self.abrir(&hacia.calificado())?;
            let busqueda = buscar_vivos(&destino, hacia, &clave)?;
            v.push(Relacionados {
                tabla: hacia.calificado(),
                relacion: r,
                clave: clave.valor,
                busqueda,
            });
        }
        Ok(v)
    }

    /// Comprueba contra los datos las relaciones de `fuente` (o solo
    /// `relacion`): cuenta los hijos vivos cuya clave no tiene padre vivo.
    pub fn comprobar_relaciones(
        &self,
        fuente: &str,
        relacion: Option<&str>,
    ) -> Resultado<Vec<Comprobacion>> {
        let todas = self.relaciones(fuente)?;
        let elegidas: Vec<Relacion> = match relacion {
            Some(n) => vec![todas
                .into_iter()
                .find(|r| r.nombre.eq_ignore_ascii_case(n))
                .ok_or_else(|| {
                    Error::Relacion(format!("no existe la relación {n} en la fuente {fuente}"))
                })?],
            None => todas,
        };
        elegidas.into_iter().map(|r| self.comprobar(r)).collect()
    }

    fn comprobar(&self, relacion: Relacion) -> Resultado<Comprobacion> {
        let padre = self.abrir(&relacion.padre.calificado())?;
        let e_padre = compilar(&padre, &relacion.padre)?;
        let mut claves = HashSet::new();
        // Largo de la clave de texto del padre, para cortar la de una hija
        // compuesta (`num_bol+cod_ser` frente a `num_bol`), como `SEEK`.
        let mut largo_padre: Option<usize> = None;
        recorrer_claves(&padre, &e_padre, &mut |_, v, completo| {
            if let Some(c) = &completo {
                largo_padre.get_or_insert(c.chars().count());
            }
            if let Some(k) = texto_clave(&v) {
                claves.insert(k);
            }
        })?;
        let hija = self.abrir(&relacion.hija.calificado())?;
        let e_hija = compilar(&hija, &relacion.hija)?;
        let cortar = e_hija.campo_unico(hija.cabecera()).is_none();
        let mut c = Comprobacion {
            relacion,
            hijos: 0,
            sin_clave: 0,
            sin_padre: 0,
            ejemplos: Vec::new(),
        };
        recorrer_claves(&hija, &e_hija, &mut |n, v, completo| {
            let v = match (cortar, largo_padre, completo) {
                (true, Some(l), Some(c)) if c.chars().count() > l => {
                    let corto: String = c.chars().take(l).collect();
                    Valor::Texto(corto.trim_end().to_string())
                }
                _ => v,
            };
            match texto_clave(&v) {
                None => c.sin_clave += 1,
                Some(k) => {
                    c.hijos += 1;
                    if !claves.contains(&k) {
                        c.sin_padre += 1;
                        if c.ejemplos.len() < MAX_EJEMPLOS {
                            c.ejemplos.push((n, k));
                        }
                    }
                }
            }
        })?;
        Ok(c)
    }

    /// La relación declarada `d` vista desde la fuente `f`, si `f` participa.
    fn declarada(
        &self,
        d: &crate::fuentes::DefinicionRelacion,
        f: &Fuente<'_>,
    ) -> Option<Relacion> {
        let extremo = |texto: &str| -> Option<(Extremo, bool)> {
            let (fuente, tabla, campo) = partir_extremo(texto)?;
            let (fuente, propia) = self.fuente_vista_desde(fuente, f);
            Some((
                Extremo {
                    fuente,
                    tabla: tabla.to_string(),
                    clave: campo.to_string(),
                    tag: None,
                },
                propia,
            ))
        };
        let (padre, p) = extremo(&d.padre)?;
        let (hija, h) = extremo(&d.hija)?;
        (p || h).then(|| Relacion {
            nombre: d.nombre.clone(),
            padre,
            hija,
            origen: Origen::Declarada,
        })
    }

    /// En qué fuente se lee un extremo declarado sobre `nombre` cuando se
    /// navega desde `f`, y si es la propia `f`.
    fn fuente_vista_desde(&self, nombre: &str, f: &Fuente<'_>) -> (String, bool) {
        if nombre == f.nombre || f.def.prueba_de.as_deref() == Some(nombre) {
            return (f.nombre.to_string(), true);
        }
        if f.def.prueba_de.is_some() {
            let copias: Vec<&String> = self
                .fuentes
                .iter()
                .filter(|(_, d)| d.prueba_de.as_deref() == Some(nombre))
                .map(|(n, _)| n)
                .collect();
            if let [unica] = copias.as_slice() {
                return ((*unica).clone(), false);
            }
        }
        (nombre.to_string(), false)
    }
}

fn partir(calificado: &str) -> Resultado<(&str, &str)> {
    calificado.split_once('.').ok_or_else(|| {
        Error::Configuracion(format!(
            "{calificado:?} no es un nombre calificado (fuente.tabla)"
        ))
    })
}

/// Relaciones de los DBC de la carpeta de la fuente: objetos `Relation` y
/// cascadas del código RI.
fn de_dbc(f: &Fuente<'_>) -> Resultado<Vec<Relacion>> {
    let mut v: Vec<Relacion> = Vec::new();
    for ruta in archivos_dbc(f.carpeta())? {
        let dbc = Dbc::abrir(&ruta)?;
        let tabla = |nombre: &str| -> String {
            dbc.ruta_tabla(nombre)
                .ok()
                .and_then(|r| r.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_else(|| nombre.to_string())
        };
        let extremo_tag = |nombre: &str, tag: &str| -> Extremo {
            let archivo = tabla(nombre);
            let clave = f
                .abrir(&archivo)
                .ok()
                .and_then(|t| {
                    let i = t.indice().ok()??;
                    i.tag(tag).map(|x| x.tag.expresion.trim().to_string())
                })
                .unwrap_or_default();
            Extremo {
                fuente: f.nombre.to_string(),
                tabla: archivo,
                clave,
                tag: Some(tag.to_string()),
            }
        };
        for r in dbc.relaciones() {
            let padre = extremo_tag(&r.padre, &r.tag_padre);
            let hija = extremo_tag(&r.hija, &r.tag_hija);
            let nombre = nombre_libre(&v, &r.padre, &r.hija);
            v.push(Relacion {
                nombre,
                padre,
                hija,
                origen: Origen::Dbc { riinfo: r.riinfo },
            });
        }
        let Some(Ok(ri)) = dbc.procedimientos().map(crate::ri::analizar) else {
            continue;
        };
        for (padre_dbc, c) in ri.cascadas() {
            let padre = Extremo {
                fuente: f.nombre.to_string(),
                tabla: tabla(padre_dbc),
                clave: c.expr_padre.clone(),
                tag: None,
            };
            let hija = Extremo {
                fuente: f.nombre.to_string(),
                tabla: tabla(&c.hija),
                clave: c.expr_hija.clone(),
                tag: c.tag_hija.clone(),
            };
            // Si el DBC ya la tiene, se queda la del DBC.
            let repetida = v.iter().any(|r| {
                r.padre.tabla.eq_ignore_ascii_case(&padre.tabla)
                    && r.hija.tabla.eq_ignore_ascii_case(&hija.tabla)
                    && r.padre.clave.eq_ignore_ascii_case(&padre.clave)
            });
            if !repetida {
                let nombre = nombre_libre(&v, padre_dbc, &c.hija);
                v.push(Relacion {
                    nombre,
                    padre,
                    hija,
                    origen: Origen::Ri,
                });
            }
        }
    }
    Ok(v)
}

/// `padre_hija` en minúsculas, con `_2`, `_3`... si ya existe.
fn nombre_libre(v: &[Relacion], padre: &str, hija: &str) -> String {
    let base = format!("{padre}_{hija}").to_ascii_lowercase();
    let existe = |n: &str| v.iter().any(|r| r.nombre == n);
    if !existe(&base) {
        return base;
    }
    (2..)
        .map(|i| format!("{base}_{i}"))
        .find(|n| !existe(n))
        .expect("siempre hay un nombre libre")
}

/// Archivos `.dbc` de una carpeta, ordenados.
fn archivos_dbc(carpeta: &Path) -> Resultado<Vec<PathBuf>> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(carpeta).map_err(|e| Error::de_es(carpeta, e))? {
        let ruta = e.map_err(|e| Error::de_es(carpeta, e))?.path();
        let es_dbc = ruta
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("dbc"));
        if es_dbc && ruta.is_file() {
            v.push(ruta);
        }
    }
    v.sort();
    Ok(v)
}

/// La clave de un extremo compilada contra su tabla.
fn compilar(t: &Tabla, e: &Extremo) -> Resultado<Expresion> {
    if e.clave.is_empty() {
        return Err(Error::Relacion(format!(
            "no se conoce la expresión del tag {} de {}",
            e.tag.as_deref().unwrap_or_default(),
            e.calificado()
        )));
    }
    Expresion::compilar(&e.clave, t.cabecera(), t.codepage())
        .map_err(|err| Error::Relacion(format!("clave {} de {}: {err}", e.clave, e.calificado())))
}

/// Clave de un registro: el valor (sin espacios finales) y, si es texto,
/// el texto completo, para buscar en tags compuestos como VFP.
struct Clave {
    valor: Valor,
    completo: Option<String>,
    /// La expresión no es un solo campo (p. ej. `num_bol+cod_ser`).
    compuesta: bool,
}

fn clave_de_registro(t: &Tabla, e: &Extremo, numero: u32) -> Resultado<Clave> {
    let expr = compilar(t, e)?;
    let crudo = t.crudos(&[numero])?.pop().map(|(_, b)| b).ok_or_else(|| {
        Error::Relacion(format!("{} no tiene el registro {numero}", e.calificado()))
    })?;
    let (valor, completo) = evaluar(t, &expr, &crudo)?;
    Ok(Clave {
        valor,
        completo,
        compuesta: expr.campo_unico(t.cabecera()).is_none(),
    })
}

/// Valor de la expresión en el registro y, si es texto, el texto completo.
fn evaluar(t: &Tabla, expr: &Expresion, crudo: &[u8]) -> Resultado<(Valor, Option<String>)> {
    let ctx = Contexto {
        cabecera: t.cabecera(),
        registro: crudo,
    };
    let v = expr
        .evaluar(&ctx)
        .map_err(|m| Error::Relacion(format!("{} en {}: {m}", expr.texto(), t.ruta().display())))?;
    Ok(match v {
        V::C(b) => {
            let completo = t.codepage().decodificar(&b);
            (
                Valor::Texto(completo.trim_end().to_string()),
                Some(completo),
            )
        }
        V::N(d) => (Valor::Numero(d), None),
        V::D(Some(d)) => (Valor::Fecha(d), None),
        V::T(Some(d)) => (Valor::FechaHora(d), None),
        V::D(None) | V::T(None) => (Valor::Vacio, None),
        V::L(b) => (Valor::Logico(b), None),
        V::Nulo => (Valor::Nulo, None),
    })
}

/// Busca la clave en el extremo `e` de la tabla `t` y deja solo los vivos.
///
/// Con un tag de texto se busca como `SEEK` con `SET EXACT OFF`, que es lo
/// que hace VFP con una relación: si el tag es compuesto y la clave más
/// corta, por prefijo; si la clave sale de una expresión compuesta y es más
/// larga que la del tag, se corta a la longitud del tag.
fn buscar_vivos(t: &Tabla, e: &Extremo, clave: &Clave) -> Resultado<Busqueda> {
    let vacia = match &clave.valor {
        Valor::Texto(s) => s.is_empty(),
        v => v.es_nulo_o_vacio(),
    };
    if vacia {
        return Ok(Busqueda {
            registros: Vec::new(),
            via: Via::Recorrido {
                motivo: "la clave está en blanco: no se busca".into(),
            },
        });
    }
    let mut criterio = Criterio::Igual(clave.valor.clone());
    // El tag que da el DBC o el código RI, si la tabla lo tiene; si no, el
    // campo (con otro tag sobre él o recorriendo la tabla).
    let tag = match &e.tag {
        Some(nombre) => t.indice()?.and_then(|i| i.tag(nombre).cloned()),
        None => None,
    };
    let sobre = match &tag {
        Some(ti) => {
            if let Some(completo) = &clave.completo {
                let largo = ti.tag.longitud_clave;
                let destino_compuesto = ti
                    .expresion
                    .as_ref()
                    .is_ok_and(|x| x.campo_unico(t.cabecera()).is_none());
                let n = completo.chars().count();
                if clave.compuesta && n > largo {
                    let corto: String = completo.chars().take(largo).collect();
                    criterio = Criterio::Igual(Valor::Texto(corto.trim_end().to_string()));
                } else if destino_compuesto && n < largo {
                    criterio = Criterio::Prefijo(completo.clone());
                }
            }
            Sobre::Tag(ti.nombre())
        }
        None if t.esquema().posicion(&e.clave).is_some() => Sobre::Campo(&e.clave),
        // Una expresión declarada: se evalúa en cada registro.
        None => return recorrer_igual(t, e, &clave.valor),
    };
    let mut b = t.buscar(sobre, &criterio, ModoBusqueda::Auto)?;
    b.registros.retain(|r| !r.borrado);
    Ok(b)
}

/// Registros vivos cuya clave (una expresión sin tag) es igual a `valor`.
fn recorrer_igual(t: &Tabla, e: &Extremo, valor: &Valor) -> Resultado<Busqueda> {
    let expr = compilar(t, e)?;
    let buscada = texto_clave(valor);
    let mut numeros = Vec::new();
    recorrer_claves(t, &expr, &mut |n, v, _| {
        if texto_clave(&v) == buscada {
            numeros.push(n);
        }
    })?;
    Ok(Busqueda {
        registros: t.registros(&numeros)?,
        via: Via::Recorrido {
            motivo: format!("la clave {} es una expresión sin tag", e.clave),
        },
    })
}

/// Recorre los registros vivos con la clave de cada uno.
fn recorrer_claves(
    t: &Tabla,
    expr: &Expresion,
    f: &mut dyn FnMut(u32, Valor, Option<String>),
) -> Resultado<()> {
    let mut error = None;
    t.recorrer_crudo(&mut |n, bytes| {
        if bytes[0] == crate::dbf::BANDERA_BORRADO {
            return Ok(crate::Control::Seguir);
        }
        match evaluar(t, expr, bytes) {
            Ok((v, completo)) => {
                f(n, v, completo);
                Ok(crate::Control::Seguir)
            }
            Err(e) => {
                error = Some(e);
                Ok(crate::Control::Parar)
            }
        }
    })?;
    error.map_or(Ok(()), Err)
}

/// Clave comparable entre tablas; `None` si está en blanco.
fn texto_clave(v: &Valor) -> Option<String> {
    match v {
        Valor::Texto(s) if s.is_empty() => None,
        Valor::Texto(s) => Some(s.clone()),
        Valor::Numero(d) | Valor::Moneda(d) => Some(d.normalize().to_string()),
        Valor::Entero(i) => Some(i.to_string()),
        Valor::Nulo | Valor::Vacio => None,
        otro => Some(format!("{otro:?}")),
    }
}
