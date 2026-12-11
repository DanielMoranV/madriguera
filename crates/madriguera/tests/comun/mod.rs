//! Generador de tablas sintéticas para las pruebas.
//!
//! Las pruebas nunca usan tablas reales: pueden contener datos personales.
//! Este generador escribe bytes según la especificación del formato; las
//! pruebas diferenciales contra Visual FoxPro real son una fase aparte.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

pub struct CampoDef {
    pub nombre: &'static str,
    pub tipo: u8,
    pub longitud: u8,
    pub decimales: u8,
    pub flags: u8,
}

pub struct ConstructorDbf {
    pub version: u8,
    pub codepage: u8,
    pub flags: u8,
    pub campos: Vec<CampoDef>,
    pub registros: Vec<Vec<u8>>,
    /// Si es `Some`, se escribe este conteo en lugar del real.
    pub registros_cabecera: Option<u32>,
    pub eof_final: bool,
    /// Añade el bloque de 263 bytes del backlink de VFP con este texto.
    pub backlink: Option<String>,
}

impl ConstructorDbf {
    pub fn vfp() -> Self {
        Self {
            version: 0x30,
            codepage: 0x03,
            flags: 0,
            campos: Vec::new(),
            registros: Vec::new(),
            registros_cabecera: None,
            eof_final: true,
            backlink: Some(String::new()),
        }
    }

    pub fn dbase3() -> Self {
        Self {
            version: 0x03,
            codepage: 0,
            flags: 0,
            campos: Vec::new(),
            registros: Vec::new(),
            registros_cabecera: None,
            eof_final: true,
            backlink: None,
        }
    }

    pub fn campo(mut self, nombre: &'static str, tipo: u8, longitud: u8, decimales: u8) -> Self {
        self.campos.push(CampoDef {
            nombre,
            tipo,
            longitud,
            decimales,
            flags: 0,
        });
        self
    }

    pub fn campo_flags(
        mut self,
        nombre: &'static str,
        tipo: u8,
        longitud: u8,
        decimales: u8,
        flags: u8,
    ) -> Self {
        self.campos.push(CampoDef {
            nombre,
            tipo,
            longitud,
            decimales,
            flags,
        });
        self
    }

    pub fn longitud_registro(&self) -> usize {
        1 + self
            .campos
            .iter()
            .map(|c| c.longitud as usize)
            .sum::<usize>()
    }

    /// Añade un registro. Cada valor se rellena con espacios hasta la longitud
    /// del campo; los valores más largos hacen fallar la prueba.
    pub fn registro(mut self, bandera: u8, valores: &[&[u8]]) -> Self {
        assert_eq!(valores.len(), self.campos.len(), "número de valores");
        let mut r = vec![bandera];
        for (campo, valor) in self.campos.iter().zip(valores) {
            let largo = campo.longitud as usize;
            assert!(
                valor.len() <= largo,
                "valor demasiado largo para {}",
                campo.nombre
            );
            r.extend_from_slice(valor);
            r.extend(std::iter::repeat_n(b' ', largo - valor.len()));
        }
        self.registros.push(r);
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let n_campos = self.campos.len();
        let backlink = if self.backlink.is_some() { 263 } else { 0 };
        let longitud_cabecera = 32 + 32 * n_campos + 1 + backlink;
        let lr = self.longitud_registro();
        let mut b = Vec::new();
        b.push(self.version);
        b.extend_from_slice(&[126, 12, 9]); // 2026-12-09
        let n = self
            .registros_cabecera
            .unwrap_or(self.registros.len() as u32);
        b.extend_from_slice(&n.to_le_bytes());
        b.extend_from_slice(&(longitud_cabecera as u16).to_le_bytes());
        b.extend_from_slice(&(lr as u16).to_le_bytes());
        b.extend_from_slice(&[0u8; 16]);
        b.push(self.flags);
        b.push(self.codepage);
        b.extend_from_slice(&[0u8; 2]);
        let mut desplazamiento = 1u32;
        for c in &self.campos {
            let mut d = [0u8; 32];
            d[..c.nombre.len()].copy_from_slice(c.nombre.as_bytes());
            d[11] = c.tipo;
            if self.version >= 0x30 {
                d[12..16].copy_from_slice(&desplazamiento.to_le_bytes());
            }
            d[16] = c.longitud;
            d[17] = c.decimales;
            d[18] = c.flags;
            b.extend_from_slice(&d);
            desplazamiento += c.longitud as u32;
        }
        b.push(0x0D);
        if let Some(texto) = &self.backlink {
            let mut bl = [0u8; 263];
            bl[..texto.len()].copy_from_slice(texto.as_bytes());
            b.extend_from_slice(&bl);
        }
        assert_eq!(b.len(), longitud_cabecera);
        for r in &self.registros {
            assert_eq!(r.len(), lr);
            b.extend_from_slice(r);
        }
        if self.eof_final {
            b.push(0x1A);
        }
        b
    }

    pub fn escribir(&self, carpeta: &Path, nombre: &str) -> PathBuf {
        let ruta = carpeta.join(nombre);
        std::fs::write(&ruta, self.bytes()).unwrap();
        ruta
    }
}

/// Generador de archivos memo FPT.
pub struct ConstructorFpt {
    pub tamano_bloque: u16,
    bloques: Vec<u8>,
}

impl ConstructorFpt {
    pub fn nuevo(tamano_bloque: u16) -> Self {
        Self {
            tamano_bloque,
            bloques: Vec::new(),
        }
    }

    fn primer_bloque(&self) -> u32 {
        512u32.div_ceil(self.tamano_bloque as u32)
    }

    /// Añade un memo y devuelve su número de bloque.
    pub fn agregar(&mut self, tipo: u32, datos: &[u8]) -> u32 {
        let tb = self.tamano_bloque as usize;
        let bloque = self.primer_bloque() + (self.bloques.len() / tb) as u32;
        self.bloques.extend_from_slice(&tipo.to_be_bytes());
        self.bloques
            .extend_from_slice(&(datos.len() as u32).to_be_bytes());
        self.bloques.extend_from_slice(datos);
        let resto = self.bloques.len() % tb;
        if resto != 0 {
            self.bloques.extend(std::iter::repeat_n(0, tb - resto));
        }
        bloque
    }

    pub fn bytes(&self) -> Vec<u8> {
        let tb = self.tamano_bloque as usize;
        let mut b = vec![0u8; self.primer_bloque() as usize * tb];
        let siguiente = self.primer_bloque() + (self.bloques.len() / tb) as u32;
        b[0..4].copy_from_slice(&siguiente.to_be_bytes());
        b[6..8].copy_from_slice(&self.tamano_bloque.to_be_bytes());
        b.extend_from_slice(&self.bloques);
        b
    }

    pub fn escribir(&self, carpeta: &Path, nombre: &str) -> PathBuf {
        let ruta = carpeta.join(nombre);
        std::fs::write(&ruta, self.bytes()).unwrap();
        ruta
    }
}

/// Fecha-hora de VFP: día juliano y milisegundos, 4 + 4 bytes LE.
pub fn fecha_hora(juliano: i32, ms: i32) -> Vec<u8> {
    let mut v = juliano.to_le_bytes().to_vec();
    v.extend_from_slice(&ms.to_le_bytes());
    v
}

pub mod cdx;
pub mod dbc;
