//! Búsquedas por índice CDX sobre una tabla, con verificación.
//!
//! Reglas de seguridad (ver `docs/LECCIONES.md`, 9 a 11):
//!
//! - **Todo resultado se verifica**: se evalúa la expresión del tag sobre el
//!   registro encontrado y su clave debe ser idéntica a la del índice. Si no
//!   coincide, la búsqueda falla con [`Error::IndiceInconsistente`]; nunca se
//!   devuelven resultados dudosos.
//! - **Plan B**: en modo [`ModoBusqueda::Auto`], si no hay tag utilizable o el
//!   índice falla, se recorre la tabla completa con la misma semántica.
//! - **Modo verificar**: hace las dos cosas y exige que coincidan.
//! - Un tag `UNIQUE` o con `FOR` no contiene todos los registros: no se usa
//!   para buscar (sí para validar).

use std::collections::HashSet;
use std::ops::Bound;
use std::sync::Arc;

use crate::cdx::{ArchivoCdx, Control, TagCdx};
use crate::dbf::{Registro, Tabla, TipoCampo, Valor};
use crate::error::{Error, Resultado};
use crate::expr::{clave_de_valor, Contexto, Expresion, Tipo, V};

/// Un tag del CDX compilado contra la estructura de la tabla.
#[derive(Debug, Clone)]
pub struct TagIndice {
    /// Datos del tag, con el byte de relleno ya fijado según su tipo.
    pub tag: TagCdx,
    pub expresion: Result<Expresion, String>,
    pub filtro: Option<Result<Expresion, String>>,
}

impl TagIndice {
    pub fn nombre(&self) -> &str {
        &self.tag.nombre
    }

    /// Por qué no se puede usar para buscar ni pidiéndolo por su nombre, o
    /// `Ok` si se puede.
    pub fn utilizable(&self) -> Result<(), String> {
        if let Err(e) = &self.expresion {
            return Err(e.clone());
        }
        if let Some(Err(e)) = &self.filtro {
            return Err(format!("filtro FOR no soportado: {e}"));
        }
        Ok(())
    }

    /// Por qué no contiene todos los registros (filtro `FOR`, `UNIQUE`), o
    /// `Ok`. Un tag así solo se usa pidiéndolo por su nombre: da los
    /// registros que VFP recorrería con `SET ORDER TO` ese tag.
    pub fn completo(&self) -> Result<(), String> {
        if self.tag.tiene_filtro() {
            return Err("tiene filtro FOR: no contiene todos los registros".into());
        }
        if self.tag.es_unico() {
            return Err("es UNIQUE: una entrada por clave, no todos los registros".into());
        }
        Ok(())
    }

    /// Por qué no se usa para buscar por campo (búsqueda automática, SQL), o
    /// `Ok` si se usa.
    pub fn uso_automatico(&self) -> Result<(), String> {
        self.utilizable().and_then(|()| self.completo())
    }
}

/// Índice estructural de una tabla.
#[derive(Debug)]
pub struct Indice {
    cdx: ArchivoCdx,
    tags: Vec<TagIndice>,
}

impl Indice {
    /// Abre el `.cdx` de la tabla, si existe.
    pub fn abrir(tabla: &Tabla) -> Resultado<Option<Self>> {
        let Some(ruta) = tabla.diagnostico().ruta_cdx.clone() else {
            return Ok(None);
        };
        let cdx = ArchivoCdx::abrir(ruta)?;
        let mut tags = Vec::new();
        for mut tag in cdx.tags()? {
            let expresion = Expresion::compilar(&tag.expresion, tabla.cabecera(), tabla.codepage())
                .map_err(|e| e.to_string());
            if let Ok(e) = &expresion {
                tag.relleno = e.tipo().relleno();
            }
            let filtro = tag.filtro.as_ref().map(|f| {
                Expresion::compilar(f, tabla.cabecera(), tabla.codepage())
                    .map_err(|e| e.to_string())
            });
            tags.push(TagIndice {
                tag,
                expresion,
                filtro,
            });
        }
        Ok(Some(Self { cdx, tags }))
    }

    pub fn archivo(&self) -> &ArchivoCdx {
        &self.cdx
    }

    pub fn tags(&self) -> &[TagIndice] {
        &self.tags
    }

    pub fn tag(&self, nombre: &str) -> Option<&TagIndice> {
        self.tags
            .iter()
            .find(|t| t.tag.nombre.eq_ignore_ascii_case(nombre))
    }

    /// Un tag utilizable cuya expresión es exactamente el campo indicado.
    ///
    /// Si hay varios, se elige de forma determinista: primero los
    /// ascendentes, luego el que se llama como el campo, luego por nombre.
    pub fn tag_para_campo(&self, tabla: &Tabla, campo: &str) -> Option<&TagIndice> {
        self.tags
            .iter()
            .filter(|t| {
                t.uso_automatico().is_ok()
                    && t.expresion
                        .as_ref()
                        .ok()
                        .and_then(|e| e.campo_unico(tabla.cabecera()))
                        .is_some_and(|c| c.nombre.eq_ignore_ascii_case(campo))
            })
            .min_by_key(|t| {
                (
                    t.tag.descendente,
                    !t.tag.nombre.eq_ignore_ascii_case(campo),
                    t.tag.nombre.clone(),
                )
            })
    }

    /// Entradas `(clave, registro)` del tag dentro del criterio, verificadas
    /// contra los datos.
    pub fn buscar(
        &self,
        tabla: &Tabla,
        tag: &TagIndice,
        criterio: &Criterio,
    ) -> Resultado<Vec<u32>> {
        let expresion = tag
            .expresion
            .as_ref()
            .map_err(|e| Error::ExpresionNoSoportada {
                expresion: tag.tag.expresion.clone(),
                motivo: e.clone(),
            })?;
        let objetivo = Objetivo {
            expresion,
            longitud: tag.tag.longitud_clave,
            nulos: tag.tag.admite_nulos(),
        };
        let Some(limites) = objetivo.limites(tabla, criterio)? else {
            return Ok(Vec::new());
        };
        let mut entradas: Vec<(Vec<u8>, u32)> = Vec::new();
        let mut visitar = |k: &[u8], r: u32| {
            if limites.contiene(k) {
                entradas.push((k.to_vec(), r));
            }
            Ok(Control::Seguir)
        };
        match &limites.claves {
            // Una lista se resuelve clave por clave: recorrer el rango entre
            // la menor y la mayor podría leer casi todo el índice.
            Some(claves) => {
                for k in claves {
                    let b = Bound::Included(k.as_slice());
                    self.cdx.recorrer_rango(&tag.tag, b, b, &mut visitar)?;
                }
            }
            None => {
                let (desde, hasta) = limites.como_bounds();
                self.cdx
                    .recorrer_rango(&tag.tag, desde, hasta, &mut visitar)?;
            }
        }
        self.verificar(tabla, &objetivo, &entradas)?;
        Ok(entradas.into_iter().map(|(_, r)| r).collect())
    }

    /// Comprueba que la clave calculada de cada registro coincide con la del
    /// índice.
    fn verificar(
        &self,
        tabla: &Tabla,
        objetivo: &Objetivo<'_>,
        entradas: &[(Vec<u8>, u32)],
    ) -> Resultado<()> {
        if entradas.is_empty() {
            return Ok(());
        }
        let maximo = entradas.iter().map(|e| e.1).max().unwrap_or(0);
        if maximo > tabla.len() || entradas.iter().any(|e| e.1 == 0) {
            if tabla.cambio()? {
                return Err(Error::ArchivoCambio {
                    ruta: tabla.ruta().to_path_buf(),
                });
            }
            return Err(self.inconsistente(format!(
                "el índice apunta al registro {maximo} y la tabla tiene {}",
                tabla.len()
            )));
        }
        let numeros: Vec<u32> = entradas.iter().map(|e| e.1).collect();
        let crudos = tabla.crudos(&numeros)?;
        let por_numero: std::collections::HashMap<u32, &Vec<u8>> =
            crudos.iter().map(|(n, b)| (*n, b)).collect();
        for (clave, numero) in entradas {
            let registro = por_numero[numero];
            let ctx = Contexto {
                cabecera: tabla.cabecera(),
                registro,
            };
            match objetivo
                .expresion
                .clave(&ctx, objetivo.longitud, objetivo.nulos)
            {
                Ok(calculada) if &calculada == clave => {}
                Ok(calculada) => {
                    return Err(self.inconsistente(format!(
                        "registro {numero}: clave en el índice {} y calculada {}",
                        hex(clave),
                        hex(&calculada)
                    )))
                }
                Err(e) => {
                    return Err(self.inconsistente(format!(
                        "registro {numero}: no se pudo calcular la clave ({e})"
                    )))
                }
            }
        }
        Ok(())
    }

    fn inconsistente(&self, motivo: String) -> Error {
        Error::IndiceInconsistente {
            ruta: self.cdx.ruta().to_path_buf(),
            motivo,
        }
    }

    /// Recorre un tag completo y lo compara con los datos.
    pub fn validar(
        &self,
        tabla: &Tabla,
        tag: &TagIndice,
        max_detalle: usize,
    ) -> Resultado<InformeValidacion> {
        let mut informe = InformeValidacion {
            tag: tag.tag.nombre.clone(),
            ..Default::default()
        };
        let expresion = match &tag.expresion {
            Ok(e) => e,
            Err(e) => {
                informe.no_validable = Some(e.clone());
                return Ok(informe);
            }
        };
        let mut entradas: Vec<(Vec<u8>, u32)> = Vec::new();
        self.cdx.recorrer(&tag.tag, &mut |k, r| {
            entradas.push((k.to_vec(), r));
            Ok(Control::Seguir)
        })?;
        informe.entradas = entradas.len() as u64;

        for par in entradas.windows(2) {
            let (a, b) = (&par[0].0, &par[1].0);
            let desordenado = if tag.tag.descendente { a < b } else { a > b };
            if desordenado {
                informe.fuera_de_orden += 1;
            }
            if tag.tag.es_unico() && a == b {
                informe.claves_repetidas += 1;
            }
        }

        let mut vistos = HashSet::with_capacity(entradas.len());
        let mut validas = Vec::with_capacity(entradas.len());
        for (k, r) in &entradas {
            if !vistos.insert(*r) {
                informe.registros_repetidos += 1;
            }
            if *r == 0 || *r > tabla.len() {
                informe.fuera_de_tabla += 1;
                informe.anotar(
                    max_detalle,
                    *r,
                    k,
                    Err("el registro no existe en la tabla".into()),
                );
            } else {
                validas.push((k.clone(), *r));
            }
        }

        // Se leen en orden físico, por bloques.
        validas.sort_by_key(|e| e.1);
        for trozo in validas.chunks(4096) {
            let numeros: Vec<u32> = trozo.iter().map(|e| e.1).collect();
            let crudos = tabla.crudos(&numeros)?;
            let por_numero: std::collections::HashMap<u32, &Vec<u8>> =
                crudos.iter().map(|(n, b)| (*n, b)).collect();
            for (k, r) in trozo {
                let ctx = Contexto {
                    cabecera: tabla.cabecera(),
                    registro: por_numero[r],
                };
                match expresion.clave(&ctx, tag.tag.longitud_clave, tag.tag.admite_nulos()) {
                    Ok(c) if &c == k => informe.correctas += 1,
                    otro => informe.anotar(max_detalle, *r, k, otro),
                }
            }
        }

        // Registros que deberían estar y no están. VFP indexa también los
        // borrados; un UNIQUE omite duplicados, así que no se comprueba.
        if !tag.tag.es_unico() {
            let filtro = match &tag.filtro {
                None => None,
                Some(Ok(f)) => Some(f),
                Some(Err(e)) => {
                    informe.ausentes_no_comprobados = Some(format!("filtro no soportado: {e}"));
                    return Ok(informe);
                }
            };
            tabla.recorrer_crudo(&mut |n, bytes| {
                if vistos.contains(&n) {
                    return Ok(Control::Seguir);
                }
                let debe = match filtro {
                    None => true,
                    Some(f) => f
                        .cumple(&Contexto {
                            cabecera: tabla.cabecera(),
                            registro: bytes,
                        })
                        .unwrap_or(true),
                };
                if debe {
                    informe.registros_ausentes += 1;
                    if informe.ejemplos_ausentes.len() < max_detalle {
                        informe.ejemplos_ausentes.push(n);
                    }
                }
                Ok(Control::Seguir)
            })?;
        } else {
            informe.ausentes_no_comprobados = Some("el tag es UNIQUE".into());
        }
        Ok(informe)
    }
}

/// Resultado de validar un tag contra los datos.
#[derive(Debug, Clone, Default)]
pub struct InformeValidacion {
    pub tag: String,
    /// Motivo por el que no se pudo validar (expresión no soportada).
    pub no_validable: Option<String>,
    pub entradas: u64,
    /// Entradas cuya clave coincide con la calculada del registro.
    pub correctas: u64,
    pub discrepancias: u64,
    pub detalle: Vec<Discrepancia>,
    pub fuera_de_orden: u64,
    pub fuera_de_tabla: u64,
    pub registros_repetidos: u64,
    /// Registros de la tabla sin entrada en el índice.
    pub registros_ausentes: u64,
    pub ejemplos_ausentes: Vec<u32>,
    pub ausentes_no_comprobados: Option<String>,
    /// En un tag `UNIQUE`, entradas con una clave que ya tiene otra.
    pub claves_repetidas: u64,
}

impl InformeValidacion {
    /// El tag coincide por completo con los datos.
    pub fn correcto(&self) -> bool {
        self.no_validable.is_none()
            && self.discrepancias == 0
            && self.fuera_de_orden == 0
            && self.fuera_de_tabla == 0
            && self.registros_repetidos == 0
            && self.registros_ausentes == 0
            && self.claves_repetidas == 0
    }

    fn anotar(
        &mut self,
        max: usize,
        registro: u32,
        clave: &[u8],
        calculada: Result<Vec<u8>, String>,
    ) {
        self.discrepancias += 1;
        if self.detalle.len() < max {
            self.detalle.push(Discrepancia {
                registro,
                clave_indice: clave.to_vec(),
                clave_calculada: calculada,
            });
        }
    }
}

#[derive(Debug, Clone)]
pub struct Discrepancia {
    pub registro: u32,
    pub clave_indice: Vec<u8>,
    pub clave_calculada: Result<Vec<u8>, String>,
}

// ------------------------------------------------------------- búsquedas

/// Qué se busca.
#[derive(Debug, Clone)]
pub enum Criterio {
    /// Clave igual al valor.
    Igual(Valor),
    /// Clave dentro de un rango; `None` deja el extremo abierto. Incluye ambos
    /// extremos.
    Rango {
        desde: Option<Valor>,
        hasta: Option<Valor>,
    },
    /// Claves de texto que empiezan por el valor.
    Prefijo(String),
    /// Clave igual a cualquiera de los valores. Con índice se consulta cada
    /// clave; sin índice basta un solo recorrido para todas.
    EnLista(Vec<Valor>),
}

/// Sobre qué expresión se busca.
#[derive(Debug, Clone, Copy)]
pub enum Sobre<'a> {
    /// Un campo de la tabla; se usa un tag cuya expresión sea ese campo.
    Campo(&'a str),
    /// Un tag por nombre; se busca sobre su expresión.
    Tag(&'a str),
}

/// Cómo resolver una búsqueda.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModoBusqueda {
    /// Índice si hay uno utilizable y funciona; si no, recorrido completo.
    #[default]
    Auto,
    /// Solo índice; error si no se puede usar.
    Indice,
    /// Índice y recorrido; error si no coinciden.
    Verificar,
    /// Solo recorrido completo.
    Recorrido,
}

/// Cómo se resolvió una búsqueda.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Via {
    Indice { tag: String },
    Verificada { tag: String },
    Recorrido { motivo: String },
}

#[derive(Debug, Clone)]
pub struct Busqueda {
    /// Registros encontrados, incluidos los borrados (ver `Registro::borrado`).
    /// En orden del índice, o físico si se recorrió la tabla.
    pub registros: Vec<Registro>,
    pub via: Via,
}

struct Objetivo<'a> {
    expresion: &'a Expresion,
    longitud: usize,
    nulos: bool,
}

struct Limites {
    desde: Option<Vec<u8>>,
    hasta: Option<Vec<u8>>,
    prefijo: Option<Vec<u8>>,
    /// Claves exactas, ordenadas y sin repetir (criterio `EnLista`).
    claves: Option<Vec<Vec<u8>>>,
}

impl Limites {
    fn contiene(&self, k: &[u8]) -> bool {
        if let Some(p) = &self.prefijo {
            return k.starts_with(p);
        }
        if let Some(c) = &self.claves {
            return c.binary_search_by(|x| x.as_slice().cmp(k)).is_ok();
        }
        self.desde.as_ref().is_none_or(|d| k >= d.as_slice())
            && self.hasta.as_ref().is_none_or(|h| k <= h.as_slice())
    }

    fn como_bounds(&self) -> (Bound<&[u8]>, Bound<&[u8]>) {
        // En un prefijo, `desde` es el prefijo (menor que cualquier clave que
        // lo empiece) y `hasta` el prefijo seguido de 0xFF.
        fn b(v: &Option<Vec<u8>>) -> Bound<&[u8]> {
            match v {
                Some(x) => Bound::Included(x.as_slice()),
                None => Bound::Unbounded,
            }
        }
        (b(&self.desde), b(&self.hasta))
    }
}

impl Objetivo<'_> {
    /// Límites en bytes de clave. `None` si el criterio no puede coincidir
    /// con nada (p. ej. un texto más largo que la clave).
    fn limites(&self, tabla: &Tabla, criterio: &Criterio) -> Resultado<Option<Limites>> {
        let codificar = |v: &Valor| self.codificar(tabla, v);
        Ok(match criterio {
            Criterio::Igual(v) => codificar(v)?.map(|k| Limites {
                desde: Some(k.clone()),
                hasta: Some(k),
                prefijo: None,
                claves: None,
            }),
            Criterio::EnLista(valores) => {
                let mut claves = Vec::with_capacity(valores.len());
                for v in valores {
                    // Un valor que no cabe en la clave no coincide con nada.
                    if let Some(k) = codificar(v)? {
                        claves.push(k);
                    }
                }
                claves.sort();
                claves.dedup();
                match (claves.first(), claves.last()) {
                    (Some(d), Some(h)) => Some(Limites {
                        desde: Some(d.clone()),
                        hasta: Some(h.clone()),
                        prefijo: None,
                        claves: Some(claves),
                    }),
                    _ => None,
                }
            }
            Criterio::Rango { desde, hasta } => {
                let d = match desde {
                    Some(v) => match codificar(v)? {
                        Some(k) => Some(k),
                        None => return Ok(None),
                    },
                    None => None,
                };
                let h = match hasta {
                    Some(v) => match codificar(v)? {
                        Some(k) => Some(k),
                        None => return Ok(None),
                    },
                    None => None,
                };
                Some(Limites {
                    desde: d,
                    hasta: h,
                    prefijo: None,
                    claves: None,
                })
            }
            Criterio::Prefijo(t) => {
                if self.expresion.tipo() != Tipo::Caracter {
                    return Err(Error::BusquedaInvalida(
                        "la búsqueda por prefijo solo vale para claves de texto".into(),
                    ));
                }
                let b = tabla.codepage().codificar(t).ok_or_else(|| {
                    Error::BusquedaInvalida(format!("{t:?} no existe en {}", tabla.codepage()))
                })?;
                if b.len() > self.longitud {
                    return Ok(None);
                }
                let mut hasta = b.clone();
                hasta.resize(self.longitud, 0xFF);
                Some(Limites {
                    desde: Some(b.clone()),
                    hasta: Some(hasta),
                    prefijo: Some(b),
                    claves: None,
                })
            }
        })
    }

    /// Codifica un valor de búsqueda como clave del tipo de la expresión.
    fn codificar(&self, tabla: &Tabla, v: &Valor) -> Resultado<Option<Vec<u8>>> {
        let tipo = self.expresion.tipo();
        let incompatible = || {
            Error::BusquedaInvalida(format!(
                "el valor {v:?} no es compatible con una clave de tipo {tipo:?}"
            ))
        };
        let valor = match (tipo, v) {
            (Tipo::Caracter, Valor::Texto(t)) => {
                let b = tabla.codepage().codificar(t).ok_or_else(|| {
                    Error::BusquedaInvalida(format!("{t:?} no existe en {}", tabla.codepage()))
                })?;
                if b.len() > self.longitud {
                    return Ok(None);
                }
                V::C(b)
            }
            (Tipo::Numerico, Valor::Numero(d) | Valor::Moneda(d)) => V::N(*d),
            (Tipo::Numerico, Valor::Entero(i)) => V::N((*i).into()),
            (Tipo::Numerico, Valor::Doble(f)) => {
                V::N(rust_decimal::Decimal::try_from(*f).map_err(|_| incompatible())?)
            }
            (Tipo::Fecha, Valor::Fecha(f)) => V::D(Some(*f)),
            (Tipo::FechaHora, Valor::FechaHora(f)) => V::T(Some(*f)),
            (Tipo::Logico, Valor::Logico(b)) => V::L(*b),
            _ => return Err(incompatible()),
        };
        clave_de_valor(&valor, self.longitud, self.nulos)
            .map(Some)
            .map_err(Error::BusquedaInvalida)
    }
}

/// Longitud de clave que tendría una expresión sin tag (para el recorrido).
fn longitud_natural(expresion: &Expresion, tabla: &Tabla) -> usize {
    match expresion.tipo() {
        Tipo::Caracter => expresion
            .campo_unico(tabla.cabecera())
            .map(|c| c.longitud)
            .unwrap_or(240),
        Tipo::Logico => 1,
        _ => 8,
    }
}

impl Tabla {
    /// Índice reutilizable entre búsquedas. Si la tabla no tiene CDX no se
    /// guarda nada, para notar uno que aparezca después.
    pub fn indice_compartido(&self) -> Resultado<Option<Arc<Indice>>> {
        let mut guarda = self.indice.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = guarda.as_ref() {
            return Ok(Some(Arc::clone(i)));
        }
        let nuevo = self.indice()?.map(Arc::new);
        guarda.clone_from(&nuevo);
        Ok(nuevo)
    }

    /// Abre el índice estructural (`.cdx`) de la tabla, si tiene.
    pub fn indice(&self) -> Resultado<Option<Indice>> {
        Indice::abrir(self)
    }

    /// Busca registros por un campo o por la expresión de un tag.
    ///
    /// La semántica es la del índice: se comparan los bytes de la clave (un
    /// texto se rellena con espacios hasta la longitud de la clave). Con
    /// [`ModoBusqueda::Auto`] el resultado es el mismo con o sin índice.
    pub fn buscar(
        &self,
        sobre: Sobre<'_>,
        criterio: &Criterio,
        modo: ModoBusqueda,
    ) -> Resultado<Busqueda> {
        let indice = match modo {
            ModoBusqueda::Recorrido => None,
            _ => match self.indice_compartido() {
                Ok(i) => i,
                Err(e) if modo == ModoBusqueda::Auto => {
                    return self.buscar_recorriendo(
                        sobre,
                        criterio,
                        None,
                        format!("no se pudo abrir el índice: {e}"),
                    );
                }
                Err(e) => return Err(e),
            },
        };
        let tag = match (&indice, sobre) {
            (Some(i), Sobre::Campo(c)) => i.tag_para_campo(self, c),
            (Some(i), Sobre::Tag(t)) => i.tag(t),
            (None, _) => None,
        };
        if let Sobre::Tag(t) = sobre {
            if tag.is_none() {
                return Err(Error::BusquedaInvalida(format!("no existe el tag {t}")));
            }
        }
        let motivo_sin_indice = match (&indice, tag) {
            _ if modo == ModoBusqueda::Recorrido => Some("se pidió recorrido completo".to_string()),
            (None, _) => Some("la tabla no tiene índice CDX".to_string()),
            (Some(_), None) => Some("ningún tag utilizable indexa ese campo".to_string()),
            // Pedido por su nombre, un tag FOR o UNIQUE vale; por campo, no.
            (Some(_), Some(t)) => match sobre {
                Sobre::Tag(_) => t.utilizable(),
                Sobre::Campo(_) => t.uso_automatico(),
            }
            .err()
            .map(|e| format!("tag {}: {e}", t.nombre())),
        };
        if let Some(motivo) = motivo_sin_indice {
            if modo == ModoBusqueda::Indice || modo == ModoBusqueda::Verificar {
                return Err(Error::BusquedaInvalida(format!(
                    "no se puede usar el índice: {motivo}"
                )));
            }
            return self.buscar_recorriendo(sobre, criterio, tag, motivo);
        }
        let (indice, tag) = (indice.as_ref().expect("hay índice"), tag.expect("hay tag"));
        let por_indice = match indice.buscar(self, tag, criterio) {
            Ok(r) => r,
            Err(e) if modo == ModoBusqueda::Auto && !matches!(e, Error::ArchivoCambio { .. }) => {
                return self.buscar_recorriendo(
                    sobre,
                    criterio,
                    Some(tag),
                    format!("el índice falló: {e}"),
                );
            }
            Err(e) => return Err(e),
        };
        if modo == ModoBusqueda::Verificar {
            let recorrido = self.buscar_recorriendo(sobre, criterio, Some(tag), String::new())?;
            let a: HashSet<u32> = por_indice.iter().copied().collect();
            let b: HashSet<u32> = recorrido.registros.iter().map(|r| r.numero).collect();
            if a != b {
                return Err(Error::IndiceInconsistente {
                    ruta: indice.archivo().ruta().to_path_buf(),
                    motivo: format!(
                        "el índice encontró {} registros y el recorrido {} ({} solo en el índice, {} solo en el recorrido)",
                        a.len(),
                        b.len(),
                        a.difference(&b).count(),
                        b.difference(&a).count()
                    ),
                });
            }
        }
        let mut registros = Vec::with_capacity(por_indice.len());
        let decodificados = self.registros(&por_indice)?;
        let por_numero: std::collections::HashMap<u32, Registro> =
            decodificados.into_iter().map(|r| (r.numero, r)).collect();
        for n in &por_indice {
            registros.push(por_numero[n].clone());
        }
        let nombre = tag.nombre().to_string();
        Ok(Busqueda {
            registros,
            via: if modo == ModoBusqueda::Verificar {
                Via::Verificada { tag: nombre }
            } else {
                Via::Indice { tag: nombre }
            },
        })
    }

    fn buscar_recorriendo(
        &self,
        sobre: Sobre<'_>,
        criterio: &Criterio,
        tag: Option<&TagIndice>,
        motivo: String,
    ) -> Resultado<Busqueda> {
        let compilada;
        let (expresion, longitud, nulos) = match (sobre, tag) {
            (_, Some(t)) if t.expresion.is_ok() => (
                t.expresion.as_ref().expect("comprobado"),
                t.tag.longitud_clave,
                t.tag.admite_nulos(),
            ),
            (Sobre::Campo(c), _) => {
                let campo = self
                    .esquema()
                    .campos()
                    .iter()
                    .find(|x| x.nombre.eq_ignore_ascii_case(c))
                    .ok_or_else(|| Error::BusquedaInvalida(format!("no existe el campo {c}")))?;
                if matches!(
                    campo.tipo,
                    TipoCampo::Memo | TipoCampo::General | TipoCampo::Blob
                ) {
                    return Err(Error::BusquedaInvalida(format!(
                        "no se puede buscar por el memo {c}"
                    )));
                }
                compilada = Expresion::compilar(&campo.nombre, self.cabecera(), self.codepage())?;
                let l = longitud_natural(&compilada, self);
                (&compilada, l, false)
            }
            (Sobre::Tag(t), _) => {
                return Err(Error::BusquedaInvalida(format!(
                    "la expresión del tag {t} no se puede evaluar"
                )))
            }
        };
        // Recorriendo, un tag FOR se respeta con su filtro; un UNIQUE no se
        // puede reproducir (VFP no pone otro registro cuando el que tenía la
        // clave la cambia, lección 30).
        let filtro = match tag {
            Some(t) if t.tag.es_unico() && matches!(sobre, Sobre::Tag(_)) => {
                return Err(Error::BusquedaInvalida(format!(
                    "el tag {} es UNIQUE: solo se puede leer por el índice ({motivo})",
                    t.nombre()
                )))
            }
            Some(t) if matches!(sobre, Sobre::Tag(_)) => match &t.filtro {
                Some(Ok(f)) => Some(f),
                _ => None,
            },
            _ => None,
        };
        let objetivo = Objetivo {
            expresion,
            longitud,
            nulos,
        };
        let Some(limites) = objetivo.limites(self, criterio)? else {
            return Ok(Busqueda {
                registros: Vec::new(),
                via: Via::Recorrido { motivo },
            });
        };
        let mut encontrados = Vec::new();
        self.recorrer_crudo(&mut |n, bytes| {
            let ctx = Contexto {
                cabecera: self.cabecera(),
                registro: bytes,
            };
            // Un registro cuya clave no se puede calcular (dato corrupto) no
            // coincide con nada.
            if filtro.is_some_and(|f| !f.cumple(&ctx).unwrap_or(false)) {
                return Ok(Control::Seguir);
            }
            if let Ok(k) = expresion.clave(&ctx, longitud, nulos) {
                if limites.contiene(&k) {
                    encontrados.push(self.decodificar(n, bytes)?);
                }
            }
            Ok(Control::Seguir)
        })?;
        Ok(Busqueda {
            registros: encontrados,
            via: Via::Recorrido { motivo },
        })
    }
}

fn hex(b: &[u8]) -> String {
    crate::dbf::valor_hex(b)
}

// ------------------------------------------------------------- valores en texto

impl Tabla {
    /// Tipo de la expresión sobre la que se buscaría: el del campo o el de la
    /// expresión del tag. Sirve para interpretar valores escritos como texto
    /// (línea de comandos, parámetros HTTP) con [`valor_desde_texto`].
    pub fn tipo_busqueda(&self, sobre: Sobre<'_>) -> Resultado<Tipo> {
        match sobre {
            Sobre::Campo(c) => {
                let campo = self
                    .esquema()
                    .campos()
                    .iter()
                    .find(|x| x.nombre.eq_ignore_ascii_case(c))
                    .ok_or_else(|| Error::BusquedaInvalida(format!("no existe el campo {c}")))?;
                Ok(Expresion::compilar(&campo.nombre, self.cabecera(), self.codepage())?.tipo())
            }
            Sobre::Tag(nombre) => {
                let indice = self.indice_compartido()?.ok_or_else(|| {
                    Error::BusquedaInvalida("la tabla no tiene índice CDX".into())
                })?;
                let tag = indice
                    .tag(nombre)
                    .ok_or_else(|| Error::BusquedaInvalida(format!("no existe el tag {nombre}")))?;
                match &tag.expresion {
                    Ok(e) => Ok(e.tipo()),
                    Err(e) => Err(Error::BusquedaInvalida(format!(
                        "la expresión del tag {nombre} no se puede evaluar: {e}"
                    ))),
                }
            }
        }
    }
}

/// Interpreta un texto como valor de búsqueda de tipo `tipo`: el texto tal
/// cual, números con punto decimal, fechas `AAAA-MM-DD`, fecha y hora
/// `AAAA-MM-DDTHH:MM:SS` y lógicos `T`/`F`.
pub fn valor_desde_texto(tipo: Tipo, texto: &str) -> Resultado<Valor> {
    let invalido = |que: &str| Error::BusquedaInvalida(format!("{que} no válido: {texto:?}"));
    let t = texto.trim();
    Ok(match tipo {
        Tipo::Caracter => Valor::Texto(texto.to_string()),
        Tipo::Numerico => Valor::Numero(
            t.parse::<rust_decimal::Decimal>()
                .map_err(|_| invalido("número"))?,
        ),
        Tipo::Fecha => Valor::Fecha(
            chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                .map_err(|_| invalido("fecha (AAAA-MM-DD)"))?,
        ),
        Tipo::FechaHora => Valor::FechaHora(
            chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S")
                .map_err(|_| invalido("fecha y hora (AAAA-MM-DDTHH:MM:SS)"))?,
        ),
        Tipo::Logico => match t.to_ascii_uppercase().as_str() {
            "T" | "Y" | ".T." | "TRUE" | "S" => Valor::Logico(true),
            "F" | "N" | ".F." | "FALSE" => Valor::Logico(false),
            _ => return Err(invalido("lógico (T o F)")),
        },
    })
}
