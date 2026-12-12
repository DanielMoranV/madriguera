//! Mantenimiento de un CDX al cambiar claves (fase 5c), como VFP 9.
//!
//! Las reglas salen de dos experimentos con VFP 9 real, con una copia del CDX
//! tras cada operación: `docs/vfp/5c_experimento.prg` (200 `REPLACE` sobre un
//! tag con divisiones frecuentes) y `docs/vfp/5c_interiores.prg` (300
//! inserciones en tres tags, para los nodos interiores). Este módulo
//! reproduce las 500 copias byte a byte, salvo la cola sin usar de los nodos
//! interiores, donde VFP deja restos de su memoria (`docs/LECCIONES.md`, 20g).
//!
//! - **Tags:** en una misma operación, en orden de creación (lo decide quien
//!   llama).
//!
//! - **Orden:** por clave y, a igual clave, por número de registro. Cada
//!   entrada de un nodo interior lleva la mayor (clave, registro) de su hija.
//! - **Borrar:** se quita la entrada de su hoja y, si era la última, se corrige
//!   la clave en los padres. Una hoja que queda vacía sale del árbol (enlaces
//!   de las hermanas y entrada del padre; un padre vacío sale también). Su
//!   página no se reutiliza: queda recodificada como hoja vacía.
//! - **Insertar:** si cabe, en su hoja. Si no y hay hermana derecha, se
//!   reparten las claves de las dos por el corte con el uso en bytes más
//!   parecido (a igualdad, menos a la izquierda). Si no cabe en dos, la hoja se
//!   parte con el mismo criterio. Sin hermana derecha, la izquierda se llena
//!   todo lo posible. La página nueva va siempre al final del archivo, a la
//!   derecha de la que se parte.
//! - **Interiores** (todas las entradas miden lo mismo): con hermana derecha,
//!   reparto a partes iguales si caben en dos; si no, en tres (el nodo, uno
//!   nuevo en medio con lo que sobra, y la hermana). Sin hermana derecha, la
//!   izquierda se queda con las entradas que caben en 488 bytes. La raíz se
//!   reparte igual en dos hijos nuevos y conserva su página.
//! - **Bytes:** una hoja se recodifica sobre sus propios bytes: lo que ya
//!   estaba libre y sigue libre no se toca; lo que se deja de usar queda a 0.
//!   El bit 0x04 del atributo sigue la regla de [`codificar`]. Un interior se
//!   reescribe entero, con ceros tras la última entrada; los nodos nuevos
//!   copian el atributo de su hermano o de la raíz sin el bit de raíz.

use std::collections::{BTreeSet, HashMap};

use super::archivo::TagCdx;
use crate::error::{Error, Resultado};
use crate::es::{ArchivoEscritura, Origen};

const PAGINA: usize = 512;
/// Bytes de una hoja para entradas y claves (512 menos la cabecera de 24).
const DATOS_HOJA: usize = 488;
const SIN_HERMANA: u32 = 0xFFFF_FFFF;
const ATTR_RAIZ: u16 = 0x01;
const ATTR_HOJA: u16 = 0x02;
/// Bit 0x04. VFP 9 lo pone en algunas raíces e interiores de `INDEX ON` (y
/// los interiores nuevos lo heredan), en la hoja de más a la izquierda que
/// crea `INDEX ON`, en las hojas cuyo ancho de entrada baja y en las páginas
/// que salen del árbol. No se usa al leer.
const ATTR_04: u16 = 0x04;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entrada {
    clave: Vec<u8>,
    registro: u32,
    /// Página hija (solo en nodos interiores).
    hija: u64,
}

impl Entrada {
    fn orden(&self) -> (&[u8], u32) {
        (&self.clave, self.registro)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Nodo {
    hoja: bool,
    attr: u16,
    izq: Option<u64>,
    der: Option<u64>,
    ent: Vec<Entrada>,
}

/// Datos del tag que hacen falta para editarlo.
#[derive(Debug, Clone)]
pub(crate) struct TagEditable {
    pub nombre: String,
    pub raiz: u64,
    pub longitud_clave: usize,
    pub relleno: u8,
}

impl From<&TagCdx> for TagEditable {
    fn from(t: &TagCdx) -> Self {
        Self {
            nombre: t.nombre.clone(),
            raiz: t.raiz,
            longitud_clave: t.longitud_clave,
            relleno: t.relleno,
        }
    }
}

/// Cambios pendientes sobre un CDX abierto para escribir.
pub(crate) struct EditorCdx<'a> {
    archivo: &'a ArchivoEscritura,
    tamano_inicial: u64,
    tamano: u64,
    /// Bytes tal como están en el archivo (o ceros, si la página es nueva).
    originales: HashMap<u64, Vec<u8>>,
    nodos: HashMap<u64, Nodo>,
    sucias: BTreeSet<u64>,
    /// Páginas que salen del árbol, con el nodo que tenían.
    liberadas: Vec<(u64, Nodo)>,
    /// Longitud de clave y relleno del tag de cada página cargada o creada.
    formato: HashMap<u64, (usize, u8)>,
    /// Bits de registro que necesitaba una hoja en memoria antes de partirse
    /// (sus claves más la nueva). Decide el bit 0x04, ver [`codificar`].
    bits_en_memoria: HashMap<u64, u32>,
    /// Cuánto incrementar el contador de cambios de la cabecera al escribir.
    cambios: u32,
}

/// Contador de cambios del CDX: bytes 8 a 11 de la cabecera del archivo,
/// big-endian. VFP lo incrementa en cada operación que cambia el índice de una
/// tabla abierta compartida, y los demás VFP lo comparan al bloquear el índice
/// para saber si deben tirar sus páginas en caché (`docs/LECCIONES.md`, 20k).
/// Abierta en exclusiva no lo toca.
const CONTADOR_DE_CAMBIOS: u64 = 8;

impl<'a> EditorCdx<'a> {
    pub fn nuevo(archivo: &'a ArchivoEscritura) -> Resultado<Self> {
        let tamano = archivo.tamano_actual()?;
        if tamano % PAGINA as u64 != 0 {
            return Err(Error::IndiceInvalido {
                ruta: archivo.ruta().to_path_buf(),
                motivo: format!("{tamano} bytes: no es múltiplo de 512"),
            });
        }
        Ok(Self {
            archivo,
            tamano_inicial: tamano,
            tamano,
            originales: HashMap::new(),
            nodos: HashMap::new(),
            sucias: BTreeSet::new(),
            liberadas: Vec::new(),
            formato: HashMap::new(),
            bits_en_memoria: HashMap::new(),
            cambios: 1,
        })
    }

    /// No incrementa el contador de cambios, como VFP con la tabla abierta
    /// en exclusiva. Para repetir los experimentos hechos así.
    #[cfg(test)]
    pub fn sin_contador(mut self) -> Self {
        self.cambios = 0;
        self
    }

    /// Incrementa el contador de cambios en `n` en vez de en uno: VFP lo
    /// incrementa una vez por operación, y una cascada de update hace varias
    /// en el mismo índice (lección 29).
    pub fn contar(mut self, n: u32) -> Self {
        self.cambios = n;
        self
    }

    fn invalido(&self, motivo: String) -> Error {
        Error::IndiceInvalido {
            ruta: self.archivo.ruta().to_path_buf(),
            motivo,
        }
    }

    // ------------------------------------------------------------ lectura

    fn nodo(&mut self, p: u64, tag: &TagEditable) -> Resultado<&mut Nodo> {
        if !self.nodos.contains_key(&p) {
            if p % PAGINA as u64 != 0 || p + PAGINA as u64 > self.tamano_inicial {
                return Err(
                    self.invalido(format!("tag {}: página {p} fuera del archivo", tag.nombre))
                );
            }
            let mut raw = vec![0u8; PAGINA];
            self.archivo.leer_exacto(p, &mut raw)?;
            let n = decodificar(&raw, tag.longitud_clave, tag.relleno)
                .map_err(|m| self.invalido(format!("tag {}, página {p}: {m}", tag.nombre)))?;
            self.originales.insert(p, raw);
            self.nodos.insert(p, n);
            self.formato.insert(p, (tag.longitud_clave, tag.relleno));
        }
        Ok(self.nodos.get_mut(&p).expect("recién cargado"))
    }

    /// Camino de la raíz a la hoja donde va (clave, registro): por cada nodo
    /// interior, la página y la entrada elegida.
    fn camino(
        &mut self,
        tag: &TagEditable,
        clave: &[u8],
        registro: u32,
    ) -> Resultado<(Vec<(u64, usize)>, u64)> {
        let mut p = tag.raiz;
        let mut cam = Vec::new();
        for _ in 0..64 {
            let n = self.nodo(p, tag)?;
            if n.hoja {
                return Ok((cam, p));
            }
            if n.ent.is_empty() {
                return Err(self.invalido(format!("tag {}: nodo interior {p} vacío", tag.nombre)));
            }
            let i = n
                .ent
                .iter()
                .position(|e| e.orden() >= (clave, registro))
                .unwrap_or(n.ent.len() - 1);
            let hija = n.ent[i].hija;
            cam.push((p, i));
            p = hija;
        }
        Err(self.invalido(format!("tag {}: árbol demasiado profundo", tag.nombre)))
    }

    /// Registros con exactamente esta clave.
    pub fn registros_con_clave(&mut self, tag: &TagEditable, clave: &[u8]) -> Resultado<Vec<u32>> {
        let (_, mut p) = self.camino(tag, clave, 0)?;
        let mut v = Vec::new();
        for _ in 0..(self.tamano / PAGINA as u64 + 1) {
            let n = self.nodo(p, tag)?.clone();
            for e in &n.ent {
                match e.clave.as_slice().cmp(clave) {
                    std::cmp::Ordering::Less => {}
                    std::cmp::Ordering::Equal => v.push(e.registro),
                    std::cmp::Ordering::Greater => return Ok(v),
                }
            }
            match n.der {
                Some(d) => p = d,
                None => return Ok(v),
            }
        }
        Err(self.invalido(format!("tag {}: ciclo en las hojas", tag.nombre)))
    }

    // ------------------------------------------------------- operaciones

    /// Quita la entrada (clave, registro). Error si no está.
    pub fn borrar(&mut self, tag: &TagEditable, clave: &[u8], registro: u32) -> Resultado<()> {
        let (cam, hp) = self.camino(tag, clave, registro)?;
        let n = self.nodo(hp, tag)?;
        let Some(i) = n
            .ent
            .iter()
            .position(|e| e.clave == clave && e.registro == registro)
        else {
            return Err(self.invalido(format!(
                "tag {}: no tiene la clave actual del registro {registro}",
                tag.nombre
            )));
        };
        n.ent.remove(i);
        self.sucias.insert(hp);
        if self.nodos[&hp].ent.is_empty() {
            return self.quitar_nodo(tag, &cam, hp);
        }
        self.actualizar_maximo(tag, &cam, hp)
    }

    /// Añade la entrada (clave, registro).
    pub fn insertar(&mut self, tag: &TagEditable, clave: &[u8], registro: u32) -> Resultado<()> {
        if clave.len() != tag.longitud_clave {
            return Err(self.invalido(format!(
                "tag {}: clave de {} bytes, se esperaban {}",
                tag.nombre,
                clave.len(),
                tag.longitud_clave
            )));
        }
        let (cam, hp) = self.camino(tag, clave, registro)?;
        let mut ent = self.nodo(hp, tag)?.ent.clone();
        let nueva = Entrada {
            clave: clave.to_vec(),
            registro,
            hija: 0,
        };
        let pos = ent
            .iter()
            .position(|e| e.orden() > nueva.orden())
            .unwrap_or(ent.len());
        ent.insert(pos, nueva);
        self.colocar(tag, &cam, hp, ent)
    }

    // ---------------------------------------------------------- internos

    fn cabe(&self, tag: &TagEditable, hoja: bool, ent: &[Entrada]) -> bool {
        if hoja {
            uso_hoja(ent, tag.longitud_clave, tag.relleno).is_some_and(|u| u <= DATOS_HOJA)
        } else {
            ent.len() <= capacidad_interior(tag.longitud_clave)
        }
    }

    fn alocar(&mut self, tag: &TagEditable) -> u64 {
        let p = self.tamano;
        self.tamano += PAGINA as u64;
        self.originales.insert(p, vec![0; PAGINA]);
        self.formato.insert(p, (tag.longitud_clave, tag.relleno));
        p
    }

    fn entrada_de(&self, p: u64) -> Entrada {
        let u = self.nodos[&p].ent.last().expect("nodo con entradas");
        Entrada {
            clave: u.clave.clone(),
            registro: u.registro,
            hija: p,
        }
    }

    /// Corrige hacia arriba la clave que los padres guardan para `hijo`.
    fn actualizar_maximo(
        &mut self,
        tag: &TagEditable,
        cam: &[(u64, usize)],
        mut hijo: u64,
    ) -> Resultado<()> {
        for &(p, i) in cam.iter().rev() {
            let m = self.entrada_de(hijo);
            let n = self.nodo(p, tag)?;
            if n.ent[i].orden() == m.orden() {
                break;
            }
            n.ent[i] = m;
            let ultima = i == n.ent.len() - 1;
            self.sucias.insert(p);
            if !ultima {
                break;
            }
            hijo = p;
        }
        Ok(())
    }

    fn quitar_nodo(&mut self, tag: &TagEditable, cam: &[(u64, usize)], p: u64) -> Resultado<()> {
        let n = self.nodos[&p].clone();
        let Some((&(pp, i), resto)) = cam.split_last() else {
            // La raíz queda vacía: se deja así, como una hoja vacía.
            let r = self.nodos.get_mut(&p).expect("cargado");
            r.ent.clear();
            r.hoja = true;
            r.attr |= ATTR_HOJA;
            self.sucias.insert(p);
            return Ok(());
        };
        self.liberadas.push((p, n.clone()));
        self.nodos.remove(&p);
        self.sucias.remove(&p);
        if let Some(izq) = n.izq {
            self.nodo(izq, tag)?.der = n.der;
            self.sucias.insert(izq);
        }
        if let Some(der) = n.der {
            self.nodo(der, tag)?.izq = n.izq;
            self.sucias.insert(der);
        }
        let padre = self.nodo(pp, tag)?;
        padre.ent.remove(i);
        let vacio = padre.ent.is_empty();
        let era_ultima = i == padre.ent.len();
        self.sucias.insert(pp);
        if vacio {
            return self.quitar_nodo(tag, resto, pp);
        }
        if era_ultima {
            self.actualizar_maximo(tag, resto, pp)?;
        }
        Ok(())
    }

    /// Deja `ent` en el nodo `p` (puede no caber) y arregla los padres.
    fn colocar(
        &mut self,
        tag: &TagEditable,
        cam: &[(u64, usize)],
        p: u64,
        ent: Vec<Entrada>,
    ) -> Resultado<()> {
        let hoja = self.nodo(p, tag)?.hoja;
        self.sucias.insert(p);
        if self.cabe(tag, hoja, &ent) {
            self.nodo(p, tag)?.ent = ent;
            return self.actualizar_maximo(tag, cam, p);
        }
        if hoja {
            if let Some((br, _, _)) = parametros_hoja(&ent, tag.longitud_clave) {
                let m = self.bits_en_memoria.entry(p).or_insert(br);
                *m = (*m).max(br);
            }
        }
        let Some((&(pp, i), resto)) = cam.split_last() else {
            return self.dividir_raiz(tag, p, ent);
        };
        let der = self.nodo(p, tag)?.der;

        // Sin hermana derecha: la izquierda se llena todo lo que pueda.
        let Some(d) = der else {
            let c = if hoja {
                (1..ent.len())
                    .rev()
                    .find(|&c| self.cabe(tag, true, &ent[..c]))
                    .ok_or_else(|| self.invalido("una sola clave no cabe en una hoja".into()))?
            } else {
                llenado_al_partir(tag.longitud_clave)
            };
            let q = self.nueva_hermana(tag, p, None, hoja, ent[c..].to_vec())?;
            self.nodo(p, tag)?.ent = ent[..c].to_vec();
            return self.nuevo_hijo(tag, pp, i, p, q, resto);
        };

        let mut todo = ent.clone();
        todo.extend(self.nodo(d, tag)?.ent.clone());
        if hoja {
            if let Some(c) = self.mejor_corte(tag, &todo) {
                self.nodo(p, tag)?.ent = todo[..c].to_vec();
                self.nodo(d, tag)?.ent = todo[c..].to_vec();
                self.sucias.insert(d);
                return self.actualizar_maximo(tag, cam, p);
            }
            let c = self
                .mejor_corte(tag, &ent)
                .ok_or_else(|| self.invalido("no se encontró cómo partir la hoja".into()))?;
            let q = self.nueva_hermana(tag, p, Some(d), true, ent[c..].to_vec())?;
            self.nodo(p, tag)?.ent = ent[..c].to_vec();
            return self.nuevo_hijo(tag, pp, i, p, q, resto);
        }
        let cap = capacidad_interior(tag.longitud_clave);
        let t = todo.len();
        if t <= 2 * cap {
            let c = t.div_ceil(2);
            self.nodo(p, tag)?.ent = todo[..c].to_vec();
            self.nodo(d, tag)?.ent = todo[c..].to_vec();
            self.sucias.insert(d);
            return self.actualizar_maximo(tag, cam, p);
        }
        // En tres: el nodo, uno nuevo en medio y la hermana. El de en medio se
        // queda con lo que sobra (5 → 2/1/2, 9 → 3/3/3).
        let a = t.div_ceil(3);
        let c = (t - a).div_ceil(2);
        let b = t - a - c;
        let q = self.nueva_hermana(tag, p, Some(d), false, todo[a..a + b].to_vec())?;
        self.nodo(p, tag)?.ent = todo[..a].to_vec();
        self.nodo(d, tag)?.ent = todo[a + b..].to_vec();
        self.sucias.insert(d);
        self.nuevo_hijo(tag, pp, i, p, q, resto)
    }

    /// Corte de una lista de claves de hoja en dos que caben, con el uso en
    /// bytes más parecido; a igualdad, el de menos claves a la izquierda.
    fn mejor_corte(&self, tag: &TagEditable, todo: &[Entrada]) -> Option<usize> {
        let mut mejor: Option<(usize, usize)> = None;
        for c in 1..todo.len() {
            let (Some(a), Some(b)) = (
                uso_hoja(&todo[..c], tag.longitud_clave, tag.relleno),
                uso_hoja(&todo[c..], tag.longitud_clave, tag.relleno),
            ) else {
                continue;
            };
            if a <= DATOS_HOJA && b <= DATOS_HOJA {
                let dif = a.abs_diff(b);
                if mejor.is_none_or(|(m, _)| dif < m) {
                    mejor = Some((dif, c));
                }
            }
        }
        mejor.map(|(_, c)| c)
    }

    /// Página nueva al final del archivo, a la derecha de `p`.
    fn nueva_hermana(
        &mut self,
        tag: &TagEditable,
        p: u64,
        der: Option<u64>,
        hoja: bool,
        ent: Vec<Entrada>,
    ) -> Resultado<u64> {
        // Un interior nuevo copia el atributo de su hermano (sin el bit de raíz).
        let attr_p = self.nodo(p, tag)?.attr;
        let q = self.alocar(tag);
        let attr = if hoja { ATTR_HOJA } else { attr_p & !ATTR_RAIZ };
        self.nodos.insert(
            q,
            Nodo {
                hoja,
                attr,
                izq: Some(p),
                der,
                ent,
            },
        );
        self.sucias.insert(q);
        self.nodo(p, tag)?.der = Some(q);
        if let Some(d) = der {
            self.nodo(d, tag)?.izq = Some(q);
            self.sucias.insert(d);
        }
        Ok(q)
    }

    /// Tras partir `p` en `p` y `q`, el padre `pp` (entrada `i`) los apunta.
    fn nuevo_hijo(
        &mut self,
        tag: &TagEditable,
        pp: u64,
        i: usize,
        p: u64,
        q: u64,
        resto: &[(u64, usize)],
    ) -> Resultado<()> {
        let ep = self.entrada_de(p);
        let eq = self.entrada_de(q);
        let mut ent = self.nodo(pp, tag)?.ent.clone();
        ent[i] = ep;
        ent.insert(i + 1, eq);
        self.colocar(tag, resto, pp, ent)
    }

    fn dividir_raiz(&mut self, tag: &TagEditable, p: u64, ent: Vec<Entrada>) -> Resultado<()> {
        let raiz = self.nodo(p, tag)?.clone();
        let c = if raiz.hoja {
            (1..ent.len())
                .rev()
                .find(|&c| self.cabe(tag, true, &ent[..c]))
                .ok_or_else(|| self.invalido("una sola clave no cabe en una hoja".into()))?
        } else {
            llenado_al_partir(tag.longitud_clave)
        };
        // Como VFP: primero la página de la derecha, luego la de la izquierda.
        let b = self.alocar(tag);
        let a = self.alocar(tag);
        // Los hijos interiores copian el atributo de la raíz sin el bit de
        // raíz: 5 → 4 en un árbol de INDEX ON de VFP 9, 1 → 0 en otros.
        let attr = if raiz.hoja {
            ATTR_HOJA
        } else {
            raiz.attr & !ATTR_RAIZ
        };
        // Al partir una raíz hoja, la izquierda sigue a la raíz vieja: conserva
        // su bit 0x04 si los bits de registro no crecen (lección 30, tags
        // FACT y UCOD tras 300 altas).
        let attr_izq = match (raiz.hoja, self.originales.get(&p)) {
            (true, Some(base)) if raiz.attr & ATTR_04 != 0 => {
                match parametros_hoja(&ent[..c], tag.longitud_clave) {
                    Some((br, _, _)) if br <= u32::from(base[20]) => attr | ATTR_04,
                    _ => attr,
                }
            }
            _ => attr,
        };
        self.nodos.insert(
            a,
            Nodo {
                hoja: raiz.hoja,
                attr: attr_izq,
                izq: None,
                der: Some(b),
                ent: ent[..c].to_vec(),
            },
        );
        self.nodos.insert(
            b,
            Nodo {
                hoja: raiz.hoja,
                attr,
                izq: Some(a),
                der: None,
                ent: ent[c..].to_vec(),
            },
        );
        self.sucias.extend([a, b, p]);
        let ea = self.entrada_de(a);
        let eb = self.entrada_de(b);
        let r = self.nodo(p, tag)?;
        r.hoja = false;
        r.attr = (r.attr & !ATTR_HOJA) | ATTR_RAIZ;
        r.ent = vec![ea, eb];
        Ok(())
    }

    // ------------------------------------------------------------ escritura

    /// Páginas que cambian, con sus bytes nuevos, en orden de offset.
    fn paginas_nuevas(&self) -> Vec<(u64, Vec<u8>)> {
        let mut v = Vec::new();
        for &p in &self.sucias {
            let Some(n) = self.nodos.get(&p) else {
                continue;
            };
            let (kl, relleno) = self.formato[&p];
            let memoria = self.bits_en_memoria.get(&p).copied();
            v.push((p, codificar(n, kl, relleno, &self.originales[&p], memoria)));
        }
        for (p, n) in &self.liberadas {
            let (kl, relleno) = self.formato[p];
            let vacio = Nodo {
                hoja: n.hoja,
                attr: n.attr | ATTR_04,
                izq: n.izq,
                der: n.der,
                ent: Vec::new(),
            };
            v.push((
                *p,
                codificar(&vacio, kl, relleno, &self.originales[p], None),
            ));
        }
        v.sort_by_key(|e| e.0);
        v
    }

    /// Escribe los cambios: primero las páginas nuevas (al final), `fsync`,
    /// luego las que ya existían y el contador de cambios, `fsync`.
    pub fn escribir(self) -> Resultado<()> {
        let paginas = self.paginas_nuevas();
        if paginas.is_empty() {
            return Ok(());
        }
        for (p, b) in paginas.iter().filter(|(p, _)| *p >= self.tamano_inicial) {
            self.archivo.escribir_en(*p, b)?;
        }
        self.archivo.sincronizar()?;
        for (p, b) in paginas.iter().filter(|(p, _)| *p < self.tamano_inicial) {
            self.archivo.escribir_en(*p, b)?;
        }
        if self.cambios > 0 {
            let mut c = [0u8; 4];
            self.archivo.leer_exacto(CONTADOR_DE_CAMBIOS, &mut c)?;
            let siguiente = u32::from_be_bytes(c).wrapping_add(self.cambios);
            self.archivo
                .escribir_en(CONTADOR_DE_CAMBIOS, &siguiente.to_be_bytes())?;
        }
        self.archivo.sincronizar()
    }
}

/// Entradas que caben en un nodo interior.
fn capacidad_interior(longitud_clave: usize) -> usize {
    (PAGINA - 12) / (longitud_clave + 8)
}

/// Entradas que VFP deja a la izquierda al partir un interior sin hermana
/// derecha (o la raíz): las que caben en el espacio de una hoja, 488 bytes
/// contando la cabecera de 12. Con claves de 40, 9 de 10 posibles.
fn llenado_al_partir(longitud_clave: usize) -> usize {
    (DATOS_HOJA - 12) / (longitud_clave + 8)
}

fn bits(n: u64) -> u32 {
    64 - n.max(1).leading_zeros()
}

/// Parámetros de una hoja: (bits de registro, bits de duplicados y de
/// recorte, bytes por entrada). Ancho mínimo en el que cabe el mayor registro.
fn parametros_hoja(ent: &[Entrada], longitud_clave: usize) -> Option<(u32, u32, usize)> {
    let bt = bits(longitud_clave as u64);
    let max = ent.iter().map(|e| e.registro).max().unwrap_or(0);
    let w = (1..=8usize).find(|&w| 8 * w as u32 >= 2 * bt + bits(u64::from(max)))?;
    Some((8 * w as u32 - 2 * bt, bt, w))
}

/// (duplicados, recorte) de cada clave al comprimirla.
fn compresion(ent: &[Entrada], longitud_clave: usize, relleno: u8) -> Vec<(usize, usize)> {
    let mut v = Vec::with_capacity(ent.len());
    let mut previa: Option<(&[u8], usize)> = None;
    for e in ent {
        let k = &e.clave;
        let recorte = k.iter().rev().take_while(|&&b| b == relleno).count();
        let dup = match previa {
            None => 0,
            Some((pk, precorte)) => {
                let comun = k.iter().zip(pk).take_while(|(a, b)| a == b).count();
                comun
                    .min(longitud_clave - recorte)
                    .min(longitud_clave - precorte)
            }
        };
        v.push((dup, recorte));
        previa = Some((k, recorte));
    }
    v
}

/// Bytes que ocupan entradas y claves en una hoja; `None` si no hay ancho
/// posible.
fn uso_hoja(ent: &[Entrada], longitud_clave: usize, relleno: u8) -> Option<usize> {
    if ent.is_empty() {
        return Some(0);
    }
    let (_, _, w) = parametros_hoja(ent, longitud_clave)?;
    Some(
        compresion(ent, longitud_clave, relleno)
            .iter()
            .map(|(d, t)| w + longitud_clave - d - t)
            .sum(),
    )
}

fn hermana(v: Option<u64>) -> [u8; 4] {
    v.map_or(SIN_HERMANA, |p| p as u32).to_le_bytes()
}

/// Bytes de un nodo. Una hoja se escribe sobre `base` (los bytes que tenía
/// la página) según las reglas del módulo.
///
/// El bit 0x04 de una hoja (deducido de los experimentos con VFP 9): se
/// enciende si quedan menos de 8 bits de registro o menos de los que
/// necesitaba la hoja en memoria antes de partirse (`bits_en_memoria`); se
/// apaga si los bits crecen respecto de la página en disco; si no, se conserva.
fn codificar(
    n: &Nodo,
    longitud_clave: usize,
    relleno: u8,
    base: &[u8],
    bits_en_memoria: Option<u32>,
) -> Vec<u8> {
    if !n.hoja {
        let mut raw = vec![0u8; PAGINA];
        raw[0..2].copy_from_slice(&n.attr.to_le_bytes());
        raw[2..4].copy_from_slice(&(n.ent.len() as u16).to_le_bytes());
        raw[4..8].copy_from_slice(&hermana(n.izq));
        raw[8..12].copy_from_slice(&hermana(n.der));
        for (i, e) in n.ent.iter().enumerate() {
            let o = 12 + i * (longitud_clave + 8);
            raw[o..o + longitud_clave].copy_from_slice(&e.clave);
            raw[o + longitud_clave..o + longitud_clave + 4]
                .copy_from_slice(&e.registro.to_be_bytes());
            raw[o + longitud_clave + 4..o + longitud_clave + 8]
                .copy_from_slice(&(e.hija as u32).to_be_bytes());
        }
        return raw;
    }
    let (br, bt, w) = parametros_hoja(&n.ent, longitud_clave).expect("comprobado al colocar");
    let bd = bt;
    let mut raw = vec![0u8; PAGINA];
    let mut datos = vec![0u8; DATOS_HOJA];
    let mut fin = DATOS_HOJA;
    for (i, (e, (dup, rec))) in n
        .ent
        .iter()
        .zip(compresion(&n.ent, longitud_clave, relleno))
        .enumerate()
    {
        let nuevos = longitud_clave - dup - rec;
        fin -= nuevos;
        datos[fin..fin + nuevos].copy_from_slice(&e.clave[dup..dup + nuevos]);
        let v = u64::from(e.registro) | ((dup as u64) << br) | ((rec as u64) << (br + bd));
        datos[i * w..(i + 1) * w].copy_from_slice(&v.to_le_bytes()[..w]);
    }
    let libre = fin - n.ent.len() * w;
    let base_es_hoja = base.iter().any(|&b| b != 0) && base[0] & ATTR_HOJA as u8 != 0;
    let mut attr = n.attr | ATTR_HOJA;
    if br < 8 || bits_en_memoria.is_some_and(|m| br < m) {
        attr |= ATTR_04;
    } else if base_es_hoja && br > u32::from(base[20]) {
        attr &= !ATTR_04;
    }
    raw[0..2].copy_from_slice(&attr.to_le_bytes());
    raw[2..4].copy_from_slice(&(n.ent.len() as u16).to_le_bytes());
    raw[4..8].copy_from_slice(&hermana(n.izq));
    raw[8..12].copy_from_slice(&hermana(n.der));
    raw[12..14].copy_from_slice(&(libre as u16).to_le_bytes());
    raw[14..18].copy_from_slice(&(u32::MAX >> 32u32.saturating_sub(br)).to_le_bytes());
    raw[18] = ((1u32 << bd) - 1) as u8;
    raw[19] = ((1u32 << bt) - 1) as u8;
    raw[20] = br as u8;
    raw[21] = bd as u8;
    raw[22] = bt as u8;
    raw[23] = w as u8;
    raw[24..].copy_from_slice(&datos);
    // Lo que ya estaba libre y sigue libre conserva sus bytes.
    if base_es_hoja {
        let n0 = u16::from_le_bytes([base[2], base[3]]) as usize;
        let ini0 = 24 + n0 * base[23] as usize;
        let fin0 = ini0 + u16::from_le_bytes([base[12], base[13]]) as usize;
        let ini1 = 24 + n.ent.len() * w;
        let fin1 = ini1 + libre;
        let (desde, hasta) = (ini0.max(ini1), fin0.min(fin1).min(PAGINA));
        if desde < hasta {
            raw[desde..hasta].copy_from_slice(&base[desde..hasta]);
        }
    }
    raw
}

fn decodificar(raw: &[u8], longitud_clave: usize, relleno: u8) -> Result<Nodo, String> {
    let attr = u16::from_le_bytes([raw[0], raw[1]]);
    let n = u16::from_le_bytes([raw[2], raw[3]]) as usize;
    let lee = |o: usize| {
        let v = u32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
        (v != SIN_HERMANA).then_some(u64::from(v))
    };
    let (izq, der) = (lee(4), lee(8));
    let hoja = attr & ATTR_HOJA != 0;
    let mut ent = Vec::with_capacity(n);
    if !hoja {
        let ancho = longitud_clave + 8;
        if 12 + n * ancho > PAGINA {
            return Err(format!("{n} entradas interiores no caben"));
        }
        for i in 0..n {
            let e = &raw[12 + i * ancho..12 + (i + 1) * ancho];
            let k = longitud_clave;
            ent.push(Entrada {
                clave: e[..k].to_vec(),
                registro: u32::from_be_bytes([e[k], e[k + 1], e[k + 2], e[k + 3]]),
                hija: u64::from(u32::from_be_bytes([e[k + 4], e[k + 5], e[k + 6], e[k + 7]])),
            });
        }
    } else {
        let mascara = u32::from_le_bytes([raw[14], raw[15], raw[16], raw[17]]);
        let (md, mt) = (raw[18] as usize, raw[19] as usize);
        let (bd, bt, w) = (raw[21] as u32, raw[22] as u32, raw[23] as usize);
        let datos = &raw[24..];
        if n > 0 && (w == 0 || w > 8 || w * n > datos.len() || bd + bt > 16) {
            return Err("metadatos de hoja inválidos".into());
        }
        let desplazamiento = 8 * w as u32 - bd - bt;
        let mut fuente = datos.len();
        let mut anterior: Vec<u8> = Vec::new();
        for i in 0..n {
            let info = &datos[i * w..(i + 1) * w];
            let mut b = [0u8; 8];
            b[..w].copy_from_slice(info);
            let v = u64::from_le_bytes(b);
            let empaquetado = (v >> desplazamiento) as usize;
            let dup = if i == 0 { 0 } else { empaquetado & md };
            let rec = (empaquetado >> bd) & mt;
            let nuevos = longitud_clave
                .checked_sub(dup + rec)
                .ok_or_else(|| format!("compresión imposible en la clave {i}"))?;
            if dup > anterior.len() || nuevos > fuente || fuente - nuevos < n * w {
                return Err(format!("clave {i} dañada"));
            }
            fuente -= nuevos;
            let mut clave = Vec::with_capacity(longitud_clave);
            clave.extend_from_slice(&anterior[..dup]);
            clave.extend_from_slice(&datos[fuente..fuente + nuevos]);
            clave.resize(longitud_clave, relleno);
            ent.push(Entrada {
                clave: clave.clone(),
                registro: (v as u32) & mascara,
                hija: 0,
            });
            anterior = clave;
        }
    }
    Ok(Nodo {
        hoja,
        attr,
        izq,
        der,
        ent,
    })
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn e(k: &str, r: u32) -> Entrada {
        let mut clave = k.as_bytes().to_vec();
        clave.resize(10, b' ');
        Entrada {
            clave,
            registro: r,
            hija: 0,
        }
    }

    /// Repite el experimento de `docs/vfp/5c_experimento.prg` y compara cada
    /// paso con la copia que guardó VFP. Necesita la carpeta del experimento:
    /// `MADRIGUERA_DIF5C=/ruta/dif5c cargo test -- --ignored repite`.
    #[test]
    #[ignore = "necesita la carpeta del experimento con VFP"]
    fn repite_el_experimento_de_vfp() {
        use crate::cdx::archivo::ArchivoCdx;
        let base = std::path::PathBuf::from(
            std::env::var("MADRIGUERA_DIF5C").unwrap_or("/mnt/sistemas/SoporteTi/dif5c".into()),
        );
        if !base.join("ops.txt").exists() {
            eprintln!("sin la carpeta del experimento: {}", base.display());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cdx = dir.path().join("exp.cdx");
        std::fs::copy(base.join("base/exp.cdx"), &cdx).unwrap();
        let dbf = std::fs::read(base.join("base/exp.dbf")).unwrap();
        let (hl, rl) = (
            u16::from_le_bytes([dbf[8], dbf[9]]) as usize,
            u16::from_le_bytes([dbf[10], dbf[11]]) as usize,
        );
        // id N(6), k C(100), s C(10)
        let mut valores: HashMap<(u32, bool), Vec<u8>> = HashMap::new();
        for r in 1..=60u32 {
            let o = hl + (r as usize - 1) * rl;
            valores.insert((r, true), dbf[o + 7..o + 107].to_vec());
            valores.insert((r, false), dbf[o + 107..o + 117].to_vec());
        }
        let mut tags = HashMap::new();
        for t in ArchivoCdx::abrir(&cdx).unwrap().tags().unwrap() {
            let mut e = TagEditable::from(&t);
            e.relleno = b' ';
            tags.insert(t.nombre.to_uppercase(), e);
        }
        let ops = std::fs::read_to_string(base.join("ops.txt")).unwrap();
        for linea in ops.lines() {
            let c: Vec<&str> = linea.split('|').collect();
            let (paso, rec, campo) = (c[0], c[1].parse::<u32>().unwrap(), c[2]);
            let tag = &tags[campo];
            let mut nuevo = c[3].as_bytes().to_vec();
            nuevo.resize(tag.longitud_clave, b' ');
            let viejo = valores.insert((rec, campo == "K"), nuevo.clone()).unwrap();
            if viejo != nuevo {
                let a = ArchivoEscritura::abrir(&cdx).unwrap();
                let mut ed = EditorCdx::nuevo(&a).unwrap().sin_contador();
                ed.borrar(tag, &viejo, rec).unwrap();
                ed.insertar(tag, &nuevo, rec).unwrap();
                ed.escribir().unwrap();
            }
            comparar_con_vfp(&cdx, &base.join(format!("snap/{paso}.cdx")), &tags, paso);
        }
    }

    /// Compara el CDX con la copia de VFP: igual salvo la cola de los nodos
    /// interiores, donde VFP deja restos de memoria.
    fn comparar_con_vfp(
        cdx: &std::path::Path,
        foto: &std::path::Path,
        tags: &HashMap<String, TagEditable>,
        paso: &str,
    ) {
        let nuestro = std::fs::read(cdx).unwrap();
        let vfp = std::fs::read(foto).unwrap();
        assert_eq!(nuestro.len(), vfp.len(), "paso {paso}: tamaño");
        // Longitud de clave de cada nodo interior, recorriendo los árboles de VFP.
        let mut kl_de: HashMap<usize, usize> = HashMap::new();
        for t in tags.values() {
            let mut pila = vec![t.raiz as usize];
            while let Some(p) = pila.pop() {
                if p + PAGINA > vfp.len() || u16::from(vfp[p]) & ATTR_HOJA != 0 {
                    continue;
                }
                kl_de.insert(p, t.longitud_clave);
                let n = u16::from_le_bytes([vfp[p + 2], vfp[p + 3]]) as usize;
                for i in 0..n {
                    let h = 12 + i * (t.longitud_clave + 8) + t.longitud_clave + 4;
                    if p + h + 4 <= vfp.len() {
                        let b = &vfp[p + h..p + h + 4];
                        pila.push(u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
                    }
                }
            }
        }
        for p in (0..vfp.len()).step_by(PAGINA) {
            let (x, y) = (&nuestro[p..p + PAGINA], &vfp[p..p + PAGINA]);
            if x == y {
                continue;
            }
            let interior = kl_de.contains_key(&p) && x[..12] == y[..12];
            let n = u16::from_le_bytes([y[2], y[3]]) as usize;
            let fin = kl_de.get(&p).map_or(PAGINA, |kl| 12 + n * (kl + 8));
            let entradas_iguales = x[..fin] == y[..fin];
            if !(interior && entradas_iguales) {
                // Para estudiar la diferencia: MADRIGUERA_VOLCADO=ruta.cdx
                if let Ok(ruta) = std::env::var("MADRIGUERA_VOLCADO") {
                    std::fs::write(ruta, &nuestro).unwrap();
                }
            }
            assert!(
                interior && entradas_iguales,
                "paso {paso}: página {p} distinta\n  vfp {:02x?}\n  mad {:02x?}",
                &y[..24],
                &x[..24]
            );
        }
    }

    /// Repite `docs/vfp/5c_interiores.prg` (solo inserciones, tres tags, en
    /// orden de creación) y compara cada paso: `MADRIGUERA_DIF5CI=/ruta/dif5ci cargo test --
    /// --ignored interiores`.
    #[test]
    #[ignore = "necesita la carpeta del experimento con VFP"]
    fn repite_el_experimento_de_interiores() {
        use crate::cdx::archivo::ArchivoCdx;
        let base = std::path::PathBuf::from(
            std::env::var("MADRIGUERA_DIF5CI").unwrap_or("/mnt/sistemas/SoporteTi/dif5ci".into()),
        );
        if !base.join("ops.txt").exists() {
            eprintln!("sin la carpeta del experimento: {}", base.display());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cdx = dir.path().join("int.cdx");
        let origen = std::fs::read_dir(base.join("base"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("cdx")))
            .unwrap();
        std::fs::copy(origen, &cdx).unwrap();
        let mut orden = Vec::new();
        let mut tags = HashMap::new();
        // En orden de creación, como VFP (y como `Escritor`).
        let mut todos = ArchivoCdx::abrir(&cdx).unwrap().tags().unwrap();
        todos.sort_by_key(|t| t.offset_cabecera);
        for t in todos {
            let mut e = TagEditable::from(&t);
            e.relleno = b' ';
            orden.push(t.nombre.to_uppercase());
            tags.insert(t.nombre.to_uppercase(), e);
        }
        let ops = std::fs::read_to_string(base.join("ops.txt")).unwrap();
        for linea in ops.lines() {
            let c: Vec<&str> = linea.split('|').collect();
            let paso = format!("{:03}", c[0].parse::<u32>().unwrap());
            let rec: u32 = c[0].parse().unwrap();
            let a = ArchivoEscritura::abrir(&cdx).unwrap();
            let mut ed = EditorCdx::nuevo(&a).unwrap().sin_contador();
            for nombre in &orden {
                let tag = &tags[nombre];
                let i = (nombre.as_bytes()[0] - b'A') as usize;
                let mut k = c[1 + i].as_bytes().to_vec();
                k.resize(tag.longitud_clave, b' ');
                ed.insertar(tag, &k, rec).unwrap();
            }
            ed.escribir().unwrap();
            let foto = std::fs::read_dir(base.join("snap"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.file_stem().is_some_and(|s| s == paso.as_str()))
                .unwrap();
            comparar_con_vfp(&cdx, &foto, &tags, &paso);
        }
    }

    #[test]
    fn hoja_ida_y_vuelta() {
        let n = Nodo {
            hoja: true,
            attr: ATTR_HOJA,
            izq: None,
            der: Some(1024),
            ent: vec![e("ABC", 1), e("ABD", 300), e("B", 2), e("B", 7)],
        };
        let raw = codificar(&n, 10, b' ', &[0; PAGINA], None);
        assert_eq!(decodificar(&raw, 10, b' ').unwrap(), n);
        // 300 necesita 9 bits; con claves de 10 (4 bits de dup y recorte) caben
        // en 3 bytes por entrada.
        assert_eq!(raw[23], 3);
    }

    #[test]
    fn ancho_minimo_de_entrada() {
        // Claves de 2 bytes y registros < 16: entradas de 1 byte, como VFP.
        let ent = vec![Entrada {
            clave: b"AB".to_vec(),
            registro: 9,
            hija: 0,
        }];
        assert_eq!(parametros_hoja(&ent, 2), Some((4, 2, 1)));
        // Hoja vacía de una clave de 100: 2 bytes, 2 bits de registro (VFP).
        assert_eq!(parametros_hoja(&[], 100), Some((2, 7, 2)));
    }

    #[test]
    fn dup_limitado_por_el_recorte_de_la_anterior() {
        // VFP: la clave anterior C1 42 C4 00 00.. recortada a 3 bytes; la
        // siguiente comparte 4, pero solo puede tomar 3.
        let a = Entrada {
            clave: vec![0xC1, 0x42, 0xC4, 0, 0, 0, 0, 0],
            registro: 1,
            hija: 0,
        };
        let b = Entrada {
            clave: vec![0xC1, 0x42, 0xC4, 0, 0x80, 0, 0, 0],
            registro: 2,
            hija: 0,
        };
        assert_eq!(compresion(&[a, b], 8, 0), vec![(0, 5), (3, 3)]);
    }
}
