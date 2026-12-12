//! Lectura de archivos de índice compuesto `.cdx` de Visual FoxPro.
//!
//! Estructura (páginas de 512 bytes):
//!
//! ```text
//! Cabecera de tag (1024 bytes; la del directorio de tags está en el offset 0)
//!   0..3     página raíz (u32 LE)
//!   4..7     lista de páginas libres
//!   12..13   longitud de la clave (u16 LE)
//!   14       opciones: 0x01 UNIQUE, 0x08 tiene FOR, 0x20 compacto, 0x40 compuesto
//!   15       firma
//!   502..503 0 ascendente, 1 descendente
//!   512..    expresión de la clave (terminada en NUL); después, la del FOR
//!
//! Página
//!   0..1     atributos: 0x01 raíz, 0x02 hoja
//!   2..3     número de claves
//!   4..7     página hermana izquierda (-1 si no hay)
//!   8..11    página hermana derecha (-1 si no hay)
//!   interior: desde 12, por clave: clave completa + registro (u32 BE) + página hija (u32 BE)
//!             la clave de cada entrada es la mayor de su subárbol
//!   hoja:     12..13 espacio libre, 14..17 máscara de registro, 18 máscara de
//!             duplicados, 19 máscara de recorte, 20..22 bits de cada parte,
//!             23 bytes por entrada; desde 24, las entradas; las claves,
//!             comprimidas, se guardan desde el final de la página hacia atrás
//! ```
//!
//! La compresión de hojas: cada clave guarda solo los bytes que no comparte
//! con la anterior (duplicados al inicio) ni son relleno al final (recorte).
//!
//! El directorio de tags es a su vez un árbol cuyas claves son los nombres de
//! los tags y cuyos «registros» son los offsets de sus cabeceras.
//!
//! El algoritmo de lectura de hojas y de descenso es el del lector Python del
//! proyecto de origen (`cdx_reader.py`), generalizado.

use std::collections::{HashMap, HashSet};
use std::ops::Bound;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::{Error, Resultado};
use crate::es::{Archivo, Firma, Origen};

const PAGINA: usize = 512;
/// Páginas que se leen de una vez al pedir una que no está en caché. Las hojas
/// de un mismo tag suelen estar contiguas, y sobre SMB cuesta cada viaje.
const PAGINAS_POR_LECTURA: usize = 8;
/// Si la caché crece más que esto, se vacía.
const CACHE_MAXIMA: usize = 64 * 1024 * 1024 / PAGINA;
/// Profundidad máxima del árbol antes de considerarlo corrupto.
const PROFUNDIDAD_MAXIMA: usize = 64;

pub const OPCION_UNICO: u8 = 0x01;
pub const OPCION_FOR: u8 = 0x08;
/// El tag admite NULL: cada clave lleva delante un byte (0x80, o todo ceros
/// si es NULL).
pub const OPCION_NULOS: u8 = 0x02;

/// Un tag (índice) dentro del CDX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagCdx {
    pub nombre: String,
    pub offset_cabecera: u64,
    pub raiz: u64,
    pub longitud_clave: usize,
    pub opciones: u8,
    pub descendente: bool,
    /// Expresión de la clave, tal como está en el archivo.
    pub expresion: String,
    /// Expresión del filtro `FOR`, si la hay.
    pub filtro: Option<String>,
    /// Byte con el que se rellenan las claves recortadas: espacio para claves
    /// de caracteres, 0x00 para las demás. El archivo no lo guarda; se deduce
    /// del tipo de la expresión al compilar el tag contra la tabla. Por
    /// omisión, espacio.
    pub relleno: u8,
}

impl TagCdx {
    /// `UNIQUE`: solo guarda la primera aparición de cada clave. Una búsqueda
    /// por igualdad sobre él puede perder registros duplicados.
    pub fn es_unico(&self) -> bool {
        self.opciones & OPCION_UNICO != 0
    }
    /// Admite NULL: sus claves llevan un byte de marca delante.
    pub fn admite_nulos(&self) -> bool {
        self.opciones & OPCION_NULOS != 0
    }
    /// Solo contiene los registros que cumplen el `FOR`.
    pub fn tiene_filtro(&self) -> bool {
        self.opciones & OPCION_FOR != 0 || self.filtro.is_some()
    }
}

/// Qué hacer tras visitar una entrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Seguir,
    Parar,
}

#[derive(Debug)]
struct Pagina {
    hoja: bool,
    izquierda: Option<u64>,
    derecha: Option<u64>,
    /// (clave, registro, hija)
    entradas: Vec<(Vec<u8>, u32, Option<u64>)>,
}

struct Estado {
    firma: Firma,
    paginas: HashMap<u64, Arc<[u8]>>,
    tags: Vec<TagCdx>,
}

/// Archivo CDX abierto en solo lectura.
pub struct ArchivoCdx {
    origen: Arc<dyn Origen>,
    estado: Mutex<Estado>,
}

impl std::fmt::Debug for ArchivoCdx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchivoCdx")
            .field("ruta", &self.origen.ruta())
            .finish()
    }
}

impl ArchivoCdx {
    pub fn abrir(ruta: impl AsRef<Path>) -> Resultado<Self> {
        Self::desde_origen(Arc::new(Archivo::abrir(ruta)?))
    }

    pub fn desde_origen(origen: Arc<dyn Origen>) -> Resultado<Self> {
        let firma = origen.firma()?;
        let cdx = Self {
            origen,
            estado: Mutex::new(Estado {
                firma,
                paginas: HashMap::new(),
                tags: Vec::new(),
            }),
        };
        let tags = cdx.leer_tags()?;
        cdx.estado().tags = tags;
        cdx.terminar(firma)?;
        Ok(cdx)
    }

    pub fn ruta(&self) -> &Path {
        self.origen.ruta()
    }

    /// Tags del archivo, en el orden del directorio (alfabético).
    pub fn tags(&self) -> Resultado<Vec<TagCdx>> {
        let firma = self.comenzar()?;
        let tags = self.estado().tags.clone();
        self.terminar(firma)?;
        Ok(tags)
    }

    /// Tag por nombre, sin distinguir mayúsculas.
    pub fn tag(&self, nombre: &str) -> Resultado<Option<TagCdx>> {
        Ok(self
            .tags()?
            .into_iter()
            .find(|t| t.nombre.eq_ignore_ascii_case(nombre)))
    }

    /// Registros cuya clave es exactamente `clave` (de `longitud_clave` bytes),
    /// en el orden del índice.
    pub fn buscar(&self, tag: &TagCdx, clave: &[u8]) -> Resultado<Vec<u32>> {
        if clave.len() != tag.longitud_clave {
            return Ok(Vec::new());
        }
        let mut resultado = Vec::new();
        self.recorrer_rango(
            tag,
            Bound::Included(clave),
            Bound::Included(clave),
            &mut |_, r| {
                resultado.push(r);
                Ok(Control::Seguir)
            },
        )?;
        Ok(resultado)
    }

    /// Recorre, en el orden del índice, las entradas con clave dentro de los
    /// límites (comparación byte a byte). En un tag descendente el recorrido
    /// va de la mayor a la menor: VFP guarda el árbol ascendente, como el de
    /// cualquier tag, y lo lee al revés (lección 30), así que las claves
    /// iguales salen también con el registro de mayor a menor.
    pub fn recorrer_rango(
        &self,
        tag: &TagCdx,
        desde: Bound<&[u8]>,
        hasta: Bound<&[u8]>,
        visitar: &mut dyn FnMut(&[u8], u32) -> Resultado<Control>,
    ) -> Resultado<()> {
        if !tag.descendente {
            return self.recorrer_arbol(tag, desde, hasta, visitar);
        }
        let mut v: Vec<(Vec<u8>, u32)> = Vec::new();
        self.recorrer_arbol(tag, desde, hasta, &mut |k, r| {
            v.push((k.to_vec(), r));
            Ok(Control::Seguir)
        })?;
        for (k, r) in v.iter().rev() {
            if visitar(k, *r)? == Control::Parar {
                break;
            }
        }
        Ok(())
    }

    /// Recorre las entradas dentro de los límites en el orden físico del
    /// árbol (ascendente).
    fn recorrer_arbol(
        &self,
        tag: &TagCdx,
        desde: Bound<&[u8]>,
        hasta: Bound<&[u8]>,
        visitar: &mut dyn FnMut(&[u8], u32) -> Resultado<Control>,
    ) -> Resultado<()> {
        let firma = self.comenzar()?;
        // Si el archivo cambió desde que se obtuvo `tag`, su raíz puede ser
        // otra: se usa la versión vigente del directorio.
        let vigente = {
            let e = self.estado();
            e.tags
                .iter()
                .find(|t| t.nombre.eq_ignore_ascii_case(&tag.nombre))
                .cloned()
        };
        let mut vigente =
            vigente.ok_or_else(|| self.invalido(format!("el tag {} ya no existe", tag.nombre)))?;
        vigente.relleno = tag.relleno;
        let tag = &vigente;
        let (inicio, fin) = (desde, hasta);
        let antes_de_inicio = |k: &[u8]| -> bool {
            match inicio {
                Bound::Unbounded => false,
                Bound::Included(b) => self::antes(tag, k, b),
                Bound::Excluded(b) => self::antes(tag, k, b) || k == b,
            }
        };
        let despues_de_fin = |k: &[u8]| -> bool {
            match fin {
                Bound::Unbounded => false,
                Bound::Included(b) => self::antes(tag, b, k),
                Bound::Excluded(b) => self::antes(tag, b, k) || k == b,
            }
        };
        let objetivo = match inicio {
            Bound::Included(b) | Bound::Excluded(b) => Some(b),
            Bound::Unbounded => None,
        };
        let mut pagina = self.hoja_inicial(tag, objetivo)?;
        // Si las claves iguales al objetivo empezaron en la hoja anterior,
        // retroceder (defensa ante índices cuya clave interior no sea la mayor
        // de su subárbol).
        if let Some(obj) = objetivo {
            let mut pasos = 0;
            while let Some(izq) = pagina.izquierda {
                match pagina.entradas.first() {
                    Some((k, _, _)) if k.as_slice() == obj => {}
                    _ => break,
                }
                let previa = self.pagina(izq, tag.longitud_clave, tag.relleno)?;
                if !previa.hoja || previa.entradas.last().map(|e| e.0.as_slice()) != Some(obj) {
                    break;
                }
                pagina = previa;
                pasos += 1;
                if pasos > self.max_paginas() {
                    return Err(self.invalido("ciclo en las hojas hermanas"));
                }
            }
        }
        let mut visitadas = 0usize;
        loop {
            for (clave, registro, _) in &pagina.entradas {
                if antes_de_inicio(clave) {
                    continue;
                }
                if despues_de_fin(clave) {
                    return self.terminar(firma);
                }
                if visitar(clave, *registro)? == Control::Parar {
                    return self.terminar(firma);
                }
            }
            let Some(derecha) = pagina.derecha else {
                break;
            };
            visitadas += 1;
            if visitadas > self.max_paginas() {
                return Err(self.invalido("ciclo en las hojas hermanas"));
            }
            pagina = self.pagina(derecha, tag.longitud_clave, tag.relleno)?;
            if !pagina.hoja {
                return Err(self.invalido("una hermana de una hoja no es una hoja"));
            }
        }
        self.terminar(firma)
    }

    /// Recorre todas las entradas del tag en el orden del índice.
    pub fn recorrer(
        &self,
        tag: &TagCdx,
        visitar: &mut dyn FnMut(&[u8], u32) -> Resultado<Control>,
    ) -> Resultado<()> {
        self.recorrer_rango(tag, Bound::Unbounded, Bound::Unbounded, visitar)
    }

    // ---------------------------------------------------------------- internos

    fn estado(&self) -> std::sync::MutexGuard<'_, Estado> {
        // Un pánico con el candado tomado no deja el estado a medias de forma
        // peligrosa: como mucho, una caché incompleta.
        self.estado.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Inicio de operación: si el archivo cambió, se descarta la caché y se
    /// releen los tags.
    fn comenzar(&self) -> Resultado<Firma> {
        let actual = self.origen.firma()?;
        let cambio = {
            let mut e = self.estado();
            if e.firma != actual {
                e.paginas.clear();
                e.firma = actual;
                true
            } else {
                false
            }
        };
        if cambio {
            let tags = self.leer_tags()?;
            self.estado().tags = tags;
        }
        Ok(actual)
    }

    /// Fin de operación: si el archivo cambió durante la lectura, el resultado
    /// no es fiable.
    fn terminar(&self, firma: Firma) -> Resultado<()> {
        if self.origen.firma()? != firma {
            self.estado().paginas.clear();
            return Err(Error::ArchivoCambio {
                ruta: self.ruta().to_path_buf(),
            });
        }
        Ok(())
    }

    fn invalido(&self, motivo: impl Into<String>) -> Error {
        Error::IndiceInvalido {
            ruta: self.ruta().to_path_buf(),
            motivo: motivo.into(),
        }
    }

    fn max_paginas(&self) -> usize {
        (self.estado().firma.tamano as usize / PAGINA) + 1
    }

    fn bytes_pagina(&self, offset: u64) -> Resultado<Arc<[u8]>> {
        let tamano = {
            let e = self.estado();
            if let Some(p) = e.paginas.get(&offset) {
                return Ok(Arc::clone(p));
            }
            e.firma.tamano
        };
        if offset + PAGINA as u64 > tamano {
            return Err(self.invalido(format!(
                "la página {offset} está fuera del archivo ({tamano} bytes)"
            )));
        }
        let paginas = (((tamano - offset) / PAGINA as u64) as usize).clamp(1, PAGINAS_POR_LECTURA);
        let mut buf = vec![0u8; paginas * PAGINA];
        self.origen.leer_exacto(offset, &mut buf)?;
        let mut e = self.estado();
        if e.paginas.len() + paginas > CACHE_MAXIMA {
            e.paginas.clear();
        }
        for (i, trozo) in buf.chunks_exact(PAGINA).enumerate() {
            e.paginas
                .entry(offset + (i * PAGINA) as u64)
                .or_insert_with(|| Arc::from(trozo));
        }
        Ok(Arc::clone(&e.paginas[&offset]))
    }

    fn pagina(&self, offset: u64, longitud_clave: usize, relleno: u8) -> Resultado<Pagina> {
        let raw = self.bytes_pagina(offset)?;
        decodificar_pagina(&raw, longitud_clave, relleno)
            .map_err(|m| self.invalido(format!("página {offset}: {m}")))
    }

    /// Hoja donde empieza la búsqueda: la de la primera clave que no va antes
    /// que `objetivo` (en el orden del árbol), o la primera hoja.
    fn hoja_inicial(&self, tag: &TagCdx, objetivo: Option<&[u8]>) -> Resultado<Pagina> {
        let mut offset = tag.raiz;
        let mut vistas = HashSet::new();
        for _ in 0..PROFUNDIDAD_MAXIMA {
            if !vistas.insert(offset) {
                return Err(self.invalido("ciclo en el árbol"));
            }
            let pagina = self.pagina(offset, tag.longitud_clave, tag.relleno)?;
            if pagina.hoja {
                return Ok(pagina);
            }
            let elegida = match objetivo {
                None => pagina.entradas.first(),
                Some(obj) => pagina
                    .entradas
                    .iter()
                    .find(|(k, _, _)| !antes(tag, k, obj))
                    .or(pagina.entradas.last()),
            };
            let Some((_, _, Some(hija))) = elegida else {
                return Err(self.invalido(format!("nodo interior {offset} vacío o sin hija")));
            };
            offset = *hija;
        }
        Err(self.invalido("árbol demasiado profundo"))
    }

    fn leer_tags(&self) -> Resultado<Vec<TagCdx>> {
        let cab = self.bytes_pagina(0)?;
        let raiz = u32::from_le_bytes([cab[0], cab[1], cab[2], cab[3]]) as u64;
        let longitud_clave = u16::from_le_bytes([cab[12], cab[13]]) as usize;
        if longitud_clave == 0 || longitud_clave > 240 {
            return Err(self.invalido(format!(
                "longitud de clave del directorio de tags: {longitud_clave}"
            )));
        }
        // El directorio es un árbol como cualquier tag, con relleno 0x00.
        let directorio = TagCdx {
            nombre: String::new(),
            offset_cabecera: 0,
            raiz,
            longitud_clave,
            opciones: 0,
            descendente: false,
            expresion: String::new(),
            filtro: None,
            relleno: 0,
        };
        let mut pagina = self.hoja_inicial(&directorio, None)?;
        let mut tags = Vec::new();
        let mut visitadas = 0;
        loop {
            for (clave, offset, _) in &pagina.entradas {
                let nombre = String::from_utf8_lossy(clave)
                    .trim_end_matches(['\0', ' '])
                    .to_string();
                tags.push(self.leer_cabecera_tag(nombre, *offset as u64)?);
            }
            let Some(derecha) = pagina.derecha else {
                break;
            };
            visitadas += 1;
            if visitadas > self.max_paginas() {
                return Err(self.invalido("ciclo en el directorio de tags"));
            }
            pagina = self.pagina(derecha, longitud_clave, 0)?;
        }
        Ok(tags)
    }

    fn leer_cabecera_tag(&self, nombre: String, offset: u64) -> Resultado<TagCdx> {
        let a = self.bytes_pagina(offset)?;
        let b = self.bytes_pagina(offset + PAGINA as u64)?;
        let raiz = u32::from_le_bytes([a[0], a[1], a[2], a[3]]) as u64;
        let longitud_clave = u16::from_le_bytes([a[12], a[13]]) as usize;
        if longitud_clave == 0 || longitud_clave > 240 {
            return Err(self.invalido(format!("tag {nombre}: longitud de clave {longitud_clave}")));
        }
        let opciones = a[14];
        let descendente = u16::from_le_bytes([a[502], a[503]]) != 0;
        // El bloque de expresiones contiene la clave y, si hay FOR, el filtro,
        // cada una terminada en NUL. PENDIENTE DE VERIFICAR el orden con un
        // tag con FOR creado por VFP real.
        let mut partes = b
            .split(|&x| x == 0)
            .map(|s| String::from_utf8_lossy(s).trim().to_string());
        let expresion = partes.next().unwrap_or_default();
        let filtro = if opciones & OPCION_FOR != 0 {
            partes.next().filter(|s| !s.is_empty())
        } else {
            None
        };
        Ok(TagCdx {
            nombre,
            offset_cabecera: offset,
            raiz,
            longitud_clave,
            opciones,
            descendente,
            expresion,
            filtro,
            relleno: b' ',
        })
    }
}

/// `a` va antes que `b` en el orden del árbol del tag: ascendente siempre,
/// también en los descendentes.
fn antes(_tag: &TagCdx, a: &[u8], b: &[u8]) -> bool {
    a < b
}

fn decodificar_pagina(raw: &[u8], longitud_clave: usize, relleno: u8) -> Result<Pagina, String> {
    let atributos = u16::from_le_bytes([raw[0], raw[1]]);
    let cantidad = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let hermana = |b: &[u8]| {
        let v = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        (v >= 0).then_some(v as u64)
    };
    let izquierda = hermana(&raw[4..8]);
    let derecha = hermana(&raw[8..12]);
    let hoja = atributos & 0x02 != 0;

    if !hoja {
        let ancho = longitud_clave + 8;
        if 12 + cantidad * ancho > PAGINA {
            return Err(format!(
                "{cantidad} entradas interiores no caben en la página"
            ));
        }
        let entradas = (0..cantidad)
            .map(|i| {
                let e = &raw[12 + i * ancho..12 + (i + 1) * ancho];
                let k = longitud_clave;
                let registro = u32::from_be_bytes([e[k], e[k + 1], e[k + 2], e[k + 3]]);
                let hija = u32::from_be_bytes([e[k + 4], e[k + 5], e[k + 6], e[k + 7]]) as u64;
                (e[..k].to_vec(), registro, Some(hija))
            })
            .collect();
        return Ok(Pagina {
            hoja,
            izquierda,
            derecha,
            entradas,
        });
    }

    let mascara_registro = u32::from_le_bytes([raw[14], raw[15], raw[16], raw[17]]);
    let mascara_dup = raw[18] as usize;
    let mascara_recorte = raw[19] as usize;
    let bits_dup = raw[21] as u32;
    let bits_recorte = raw[22] as u32;
    let ancho = raw[23] as usize;
    let datos = &raw[24..];
    if cantidad > 0 && (ancho == 0 || ancho * cantidad > datos.len()) {
        return Err(format!(
            "metadatos de hoja inválidos (ancho {ancho}, {cantidad} claves)"
        ));
    }
    if bits_dup + bits_recorte > 16 {
        return Err("bits de duplicados y recorte exceden 16".into());
    }
    let desplazamiento = 16 - bits_recorte - bits_dup;
    let mut fuente = datos.len();
    let mut anterior: Vec<u8> = Vec::new();
    let mut entradas = Vec::with_capacity(cantidad);
    for i in 0..cantidad {
        let pos = i * ancho;
        let info = &datos[pos..pos + ancho];
        let codificado = if ancho >= 2 {
            info[ancho - 2] as u32 | ((info[ancho - 1] as u32) << 8)
        } else {
            (info[0] as u32) << 8
        };
        let empaquetado = (codificado >> desplazamiento) as usize;
        let dup = if i == 0 { 0 } else { empaquetado & mascara_dup };
        let recorte = (empaquetado >> bits_dup) & mascara_recorte;
        let nuevos = longitud_clave
            .checked_sub(dup + recorte)
            .ok_or_else(|| format!("compresión imposible en la clave {i}"))?;
        if dup > anterior.len() {
            return Err(format!(
                "la clave {i} comparte más bytes de los que tiene la anterior"
            ));
        }
        if nuevos > fuente || fuente - nuevos < cantidad * ancho {
            return Err(format!("la clave {i} invade la zona de entradas"));
        }
        fuente -= nuevos;
        let mut clave = Vec::with_capacity(longitud_clave);
        clave.extend_from_slice(&anterior[..dup]);
        clave.extend_from_slice(&datos[fuente..fuente + nuevos]);
        clave.resize(longitud_clave, relleno);
        let mut r = [0u8; 4];
        let n = ancho.min(4);
        r[..n].copy_from_slice(&info[..n]);
        let registro = u32::from_le_bytes(r) & mascara_registro;
        entradas.push((clave.clone(), registro, None));
        anterior = clave;
    }
    Ok(Pagina {
        hoja,
        izquierda,
        derecha,
        entradas,
    })
}
