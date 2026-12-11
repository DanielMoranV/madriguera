//! Generador de contenedores DBC sintéticos.

use std::path::Path;

use super::{ConstructorDbf, ConstructorFpt};

/// Una propiedad del blob `PROPERTY`.
pub fn prop(id: u8, valor: &[u8]) -> Vec<u8> {
    let mut v = ((7 + valor.len()) as u32).to_le_bytes().to_vec();
    v.extend_from_slice(&[1, 0, id]);
    v.extend_from_slice(valor);
    v
}

struct Fila {
    id: i32,
    padre: i32,
    tipo: &'static str,
    nombre: String,
    propiedades: Vec<u8>,
    codigo: Option<String>,
    riinfo: String,
    borrada: bool,
}

/// DBC con tablas, relaciones y procedimientos almacenados.
pub struct ConstructorDbc {
    filas: Vec<Fila>,
}

impl Default for ConstructorDbc {
    fn default() -> Self {
        Self::nuevo()
    }
}

impl ConstructorDbc {
    pub fn nuevo() -> Self {
        let mut c = Self { filas: Vec::new() };
        c.fila(1, "Database", "Database", Vec::new(), None, "", false);
        c
    }

    #[allow(clippy::too_many_arguments)]
    fn fila(
        &mut self,
        padre: i32,
        tipo: &'static str,
        nombre: &str,
        propiedades: Vec<u8>,
        codigo: Option<String>,
        riinfo: &str,
        borrada: bool,
    ) -> i32 {
        let id = self.filas.len() as i32 + 1;
        self.filas.push(Fila {
            id,
            padre,
            tipo,
            nombre: nombre.to_string(),
            propiedades,
            codigo,
            riinfo: riinfo.to_string(),
            borrada,
        });
        id
    }

    /// Procedimientos almacenados.
    pub fn codigo(mut self, codigo: &str) -> Self {
        self.fila(
            1,
            "Database",
            "StoredProceduresSource",
            Vec::new(),
            Some(codigo.to_string()),
            "",
            false,
        );
        self
    }

    /// Tabla `nombre` con archivo `nombre.dbf` y otras propiedades.
    pub fn tabla(mut self, nombre: &str, otras: &[(u8, &[u8])]) -> Self {
        let mut p = prop(2, &[1]);
        p.extend(prop(1, format!("{nombre}.dbf\0").as_bytes()));
        for (id, v) in otras {
            p.extend(prop(*id, v));
        }
        self.fila(1, "Table", nombre, p, None, "", false);
        self
    }

    /// Relación persistente: cuelga de la tabla hija.
    pub fn relacion(
        mut self,
        hija: &str,
        tag_hija: &str,
        padre: &str,
        tag_padre: &str,
        riinfo: &str,
        borrada: bool,
    ) -> Self {
        let id_hija = self
            .filas
            .iter()
            .find(|f| f.tipo == "Table" && f.nombre == hija)
            .expect("la tabla hija existe")
            .id;
        let mut p = prop(13, format!("{tag_hija}\0").as_bytes());
        p.extend(prop(18, format!("{padre}\0").as_bytes()));
        p.extend(prop(19, format!("{tag_padre}\0").as_bytes()));
        self.fila(id_hija, "Relation", "Relation 1", p, None, riinfo, borrada);
        self
    }

    /// Escribe `nombre.dbc` y `nombre.dct` en `dir`.
    pub fn escribir(&self, dir: &Path, nombre: &str) {
        let mut fpt = ConstructorFpt::nuevo(64);
        let mut d = ConstructorDbf::vfp()
            .campo("OBJECTID", b'I', 4, 0)
            .campo("PARENTID", b'I', 4, 0)
            .campo("OBJECTTYPE", b'C', 10, 0)
            .campo("OBJECTNAME", b'C', 128, 0)
            .campo("PROPERTY", b'M', 4, 0)
            .campo("CODE", b'M', 4, 0)
            .campo("RIINFO", b'C', 6, 0)
            .campo("USER", b'M', 4, 0);
        for f in &self.filas {
            let b_prop = if f.propiedades.is_empty() {
                0
            } else {
                fpt.agregar(1, &f.propiedades)
            };
            let b_codigo = f
                .codigo
                .as_ref()
                .map_or(0, |c| fpt.agregar(1, c.as_bytes()));
            d = d.registro(
                if f.borrada { b'*' } else { b' ' },
                &[
                    &f.id.to_le_bytes(),
                    &f.padre.to_le_bytes(),
                    f.tipo.as_bytes(),
                    f.nombre.as_bytes(),
                    &b_prop.to_le_bytes(),
                    &b_codigo.to_le_bytes(),
                    f.riinfo.as_bytes(),
                    &[0; 4],
                ],
            );
        }
        fpt.escribir(dir, &format!("{nombre}.dct"));
        d.escribir(dir, &format!("{nombre}.dbc"));
    }
}
