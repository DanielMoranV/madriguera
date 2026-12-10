//! Generador de archivos CDX sintéticos.
//!
//! Escribe el formato según la especificación y el lector Python validado en
//! producción: hojas comprimidas (duplicados al inicio, recorte al final),
//! nodos interiores con la mayor clave de cada hijo, hermanas enlazadas.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

pub const PAGINA: usize = 512;

#[derive(Clone)]
pub struct TagDef {
    pub nombre: String,
    pub expresion: String,
    pub filtro: Option<String>,
    pub longitud: usize,
    /// Relleno de las claves (espacio para texto, 0 para el resto).
    pub relleno: u8,
    pub opciones: u8,
    pub descendente: bool,
    /// Entradas (clave completa, registro). Se ordenan al construir.
    pub entradas: Vec<(Vec<u8>, u32)>,
}

impl TagDef {
    pub fn nuevo(nombre: &str, expresion: &str, longitud: usize, relleno: u8) -> Self {
        Self {
            nombre: nombre.to_string(),
            expresion: expresion.to_string(),
            filtro: None,
            longitud,
            relleno,
            opciones: 0x60, // compacto + compuesto
            descendente: false,
            entradas: Vec::new(),
        }
    }

    pub fn entrada(mut self, clave: &[u8], registro: u32) -> Self {
        let mut k = clave.to_vec();
        assert!(k.len() <= self.longitud, "clave más larga que el tag");
        k.resize(self.longitud, self.relleno);
        self.entradas.push((k, registro));
        self
    }
}

pub struct ConstructorCdx {
    pub tags: Vec<TagDef>,
    /// Máximo de claves por página: pequeño para forzar árboles de varios
    /// niveles con pocas entradas.
    pub por_pagina: usize,
}

struct Escritor {
    datos: Vec<u8>,
}

impl Escritor {
    fn reservar(&mut self, paginas: usize) -> usize {
        let off = self.datos.len();
        self.datos.resize(off + paginas * PAGINA, 0);
        off
    }
    fn pagina(&mut self, off: usize) -> &mut [u8] {
        &mut self.datos[off..off + PAGINA]
    }
}

fn bits_para(n: usize) -> u32 {
    (usize::BITS - n.leading_zeros()).max(1)
}

impl ConstructorCdx {
    pub fn nuevo(por_pagina: usize) -> Self {
        Self {
            tags: Vec::new(),
            por_pagina,
        }
    }

    pub fn tag(mut self, t: TagDef) -> Self {
        self.tags.push(t);
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut w = Escritor { datos: Vec::new() };
        let cab_directorio = w.reservar(2);
        let mut nombres: Vec<(Vec<u8>, u32)> = Vec::new();
        for t in &self.tags {
            let cab = w.reservar(2);
            let raiz = escribir_arbol(&mut w, t, self.por_pagina);
            let p = &mut w.datos[cab..cab + 2 * PAGINA];
            p[0..4].copy_from_slice(&(raiz as u32).to_le_bytes());
            p[4..8].copy_from_slice(&(-1i32).to_le_bytes());
            p[12..14].copy_from_slice(&(t.longitud as u16).to_le_bytes());
            p[14] = t.opciones;
            p[15] = 1;
            p[502..504].copy_from_slice(&(t.descendente as u16).to_le_bytes());
            let mut pool = t.expresion.as_bytes().to_vec();
            pool.push(0);
            if let Some(f) = &t.filtro {
                pool.extend_from_slice(f.as_bytes());
                pool.push(0);
            }
            p[504..506].copy_from_slice(&((t.expresion.len() + 1) as u16).to_le_bytes());
            p[512..512 + pool.len()].copy_from_slice(&pool);
            let mut nombre = t.nombre.to_uppercase().into_bytes();
            nombre.resize(10, 0);
            nombres.push((nombre, cab as u32));
        }
        // Directorio de tags: árbol con claves = nombres y relleno 0x00.
        let directorio = TagDef {
            nombre: String::new(),
            expresion: String::new(),
            filtro: None,
            longitud: 10,
            relleno: 0,
            opciones: 0x60,
            descendente: false,
            entradas: nombres,
        };
        let raiz = escribir_arbol(&mut w, &directorio, self.por_pagina);
        let p = &mut w.datos[cab_directorio..cab_directorio + PAGINA];
        p[0..4].copy_from_slice(&(raiz as u32).to_le_bytes());
        p[4..8].copy_from_slice(&(-1i32).to_le_bytes());
        p[12..14].copy_from_slice(&10u16.to_le_bytes());
        p[14] = 0x60;
        w.datos
    }

    pub fn escribir(&self, carpeta: &Path, nombre: &str) -> PathBuf {
        let ruta = carpeta.join(nombre);
        std::fs::write(&ruta, self.bytes()).unwrap();
        ruta
    }
}

/// Escribe el árbol de un tag y devuelve el offset de la raíz.
fn escribir_arbol(w: &mut Escritor, t: &TagDef, por_pagina: usize) -> usize {
    let mut entradas = t.entradas.clone();
    entradas.sort_by(|a, b| {
        let o = a.0.cmp(&b.0);
        let o = if t.descendente { o.reverse() } else { o };
        o.then(a.1.cmp(&b.1))
    });
    let kl = t.longitud;

    // Hojas.
    let grupos: Vec<&[(Vec<u8>, u32)]> = if entradas.is_empty() {
        vec![&[]]
    } else {
        entradas.chunks(por_pagina).collect()
    };
    let mut nivel: Vec<(usize, Vec<u8>, u32)> = Vec::new(); // (offset, mayor clave, registro)
    let offsets: Vec<usize> = grupos.iter().map(|_| w.reservar(1)).collect();
    for (i, g) in grupos.iter().enumerate() {
        let izq = if i > 0 { offsets[i - 1] as i32 } else { -1 };
        let der = if i + 1 < offsets.len() {
            offsets[i + 1] as i32
        } else {
            -1
        };
        let raiz = grupos.len() == 1;
        escribir_hoja(w.pagina(offsets[i]), g, kl, t.relleno, izq, der, raiz);
        if let Some(ultima) = g.last() {
            nivel.push((offsets[i], ultima.0.clone(), ultima.1));
        } else {
            nivel.push((offsets[i], vec![t.relleno; kl], 0));
        }
    }

    // Niveles interiores.
    while nivel.len() > 1 {
        let grupos: Vec<&[(usize, Vec<u8>, u32)]> = nivel.chunks(por_pagina).collect();
        let offsets: Vec<usize> = grupos.iter().map(|_| w.reservar(1)).collect();
        let mut siguiente = Vec::new();
        for (i, g) in grupos.iter().enumerate() {
            let p = w.pagina(offsets[i]);
            let raiz = grupos.len() == 1;
            p[0..2].copy_from_slice(&(if raiz { 1u16 } else { 0 }).to_le_bytes());
            p[2..4].copy_from_slice(&(g.len() as u16).to_le_bytes());
            let izq = if i > 0 { offsets[i - 1] as i32 } else { -1 };
            let der = if i + 1 < offsets.len() {
                offsets[i + 1] as i32
            } else {
                -1
            };
            p[4..8].copy_from_slice(&izq.to_le_bytes());
            p[8..12].copy_from_slice(&der.to_le_bytes());
            for (j, (hija, clave, registro)) in g.iter().enumerate() {
                let base = 12 + j * (kl + 8);
                assert!(
                    base + kl + 8 <= PAGINA,
                    "demasiadas claves interiores por página"
                );
                p[base..base + kl].copy_from_slice(clave);
                p[base + kl..base + kl + 4].copy_from_slice(&registro.to_be_bytes());
                p[base + kl + 4..base + kl + 8].copy_from_slice(&(*hija as u32).to_be_bytes());
            }
            let ultima = g.last().unwrap();
            siguiente.push((offsets[i], ultima.1.clone(), ultima.2));
        }
        nivel = siguiente;
    }
    nivel[0].0
}

fn escribir_hoja(
    p: &mut [u8],
    entradas: &[(Vec<u8>, u32)],
    kl: usize,
    relleno: u8,
    izq: i32,
    der: i32,
    raiz: bool,
) {
    let bits_clave = bits_para(kl);
    let max_registro = entradas.iter().map(|e| e.1).max().unwrap_or(1) as usize;
    let bits_reg_necesarios = bits_para(max_registro);
    let ancho = (bits_reg_necesarios + 2 * bits_clave).div_ceil(8) as usize;
    let bits_reg = ancho as u32 * 8 - 2 * bits_clave;

    let atributos: u16 = 2 | if raiz { 1 } else { 0 };
    p[0..2].copy_from_slice(&atributos.to_le_bytes());
    p[2..4].copy_from_slice(&(entradas.len() as u16).to_le_bytes());
    p[4..8].copy_from_slice(&izq.to_le_bytes());
    p[8..12].copy_from_slice(&der.to_le_bytes());
    let mascara_reg: u32 = if bits_reg >= 32 {
        u32::MAX
    } else {
        (1u32 << bits_reg) - 1
    };
    p[14..18].copy_from_slice(&mascara_reg.to_le_bytes());
    p[18] = ((1u32 << bits_clave) - 1) as u8;
    p[19] = ((1u32 << bits_clave) - 1) as u8;
    p[20] = bits_reg as u8;
    p[21] = bits_clave as u8;
    p[22] = bits_clave as u8;
    p[23] = ancho as u8;

    let datos = &mut p[24..];
    let mut fuente = datos.len();
    let mut anterior: &[u8] = &[];
    for (i, (clave, registro)) in entradas.iter().enumerate() {
        let recorte = clave.iter().rev().take_while(|&&b| b == relleno).count();
        let comun = if i == 0 {
            0
        } else {
            clave
                .iter()
                .zip(anterior)
                .take_while(|(a, b)| a == b)
                .count()
        };
        let dup = comun.min(kl - recorte);
        let nuevos = kl - dup - recorte;
        fuente -= nuevos;
        datos[fuente..fuente + nuevos].copy_from_slice(&clave[dup..dup + nuevos]);
        let total_bits = ancho as u32 * 8;
        let v: u64 = *registro as u64
            | (dup as u64) << (total_bits - 2 * bits_clave)
            | (recorte as u64) << (total_bits - bits_clave);
        let bytes = v.to_le_bytes();
        datos[i * ancho..(i + 1) * ancho].copy_from_slice(&bytes[..ancho]);
        assert!(fuente >= (i + 1) * ancho, "la hoja no cabe en la página");
        anterior = clave;
    }
    let libre = (fuente - entradas.len() * ancho) as u16;
    p[12..14].copy_from_slice(&libre.to_le_bytes());
}
