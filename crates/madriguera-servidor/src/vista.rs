//! Lo que un cliente puede ver de una tabla: campos ocultos por las
//! restricciones de `[[servidor.clientes.restricciones]]` y los tags cuya
//! expresión o filtro usa alguno de ellos (sus claves contienen el dato).

use madriguera::indice::TagIndice;
use madriguera::{Sobre, Tabla};

use crate::config::Cliente;
use crate::error::ErrorApi;

pub struct Vista {
    /// Por índice de `Esquema::campos()`.
    visible: Vec<bool>,
    restringida: bool,
}

impl Vista {
    /// Las reglas se comparan con el nombre real del archivo (sin
    /// extensión, en minúsculas), no con el de la URL: `SC0011`,
    /// `sc0011.dbf` y `Sc0011` son la misma tabla.
    pub fn nueva(cliente: &Cliente, fuente: &str, t: &Tabla) -> Self {
        let tabla = t
            .ruta()
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let campos = t.esquema().campos();
        let mut visible = vec![true; campos.len()];
        for r in cliente
            .restricciones
            .iter()
            .filter(|r| r.aplica(fuente, &tabla))
        {
            let en = |lista: &[String], nombre: &str| {
                lista.iter().any(|n| n.eq_ignore_ascii_case(nombre))
            };
            for (i, c) in campos.iter().enumerate() {
                if let Some(o) = &r.ocultar {
                    if en(o, &c.nombre) {
                        visible[i] = false;
                    }
                }
                if let Some(p) = &r.permitir {
                    if !en(p, &c.nombre) {
                        visible[i] = false;
                    }
                }
            }
        }
        let restringida = visible.iter().any(|v| !v);
        Self {
            visible,
            restringida,
        }
    }

    pub fn restringida(&self) -> bool {
        self.restringida
    }

    pub fn campo_visible(&self, i: usize) -> bool {
        self.visible.get(i).copied().unwrap_or(false)
    }

    /// Índices de los campos visibles.
    pub fn visibles(&self) -> Vec<usize> {
        (0..self.visible.len())
            .filter(|&i| self.visible[i])
            .collect()
    }

    /// Un nombre de campo que no está oculto (los que no son del esquema,
    /// como `_NullFlags`, no cuentan como ocultos).
    pub fn nombre_visible(&self, t: &Tabla, nombre: &str) -> bool {
        match t
            .esquema()
            .campos()
            .iter()
            .position(|c| c.nombre.eq_ignore_ascii_case(nombre))
        {
            Some(i) => self.visible[i],
            None => true,
        }
    }

    /// Un tag es visible si ni su expresión ni su filtro usan campos
    /// ocultos. Si no se pudo compilar, no se sabe qué usa: se oculta.
    pub fn tag_visible(&self, t: &Tabla, tag: &TagIndice) -> bool {
        if !self.restringida {
            return true;
        }
        let usa_ocultos = |e: &Result<madriguera::expr::Expresion, String>| match e {
            Ok(e) => e
                .campos_usados(t.cabecera())
                .iter()
                .any(|n| !self.nombre_visible(t, n)),
            Err(_) => true,
        };
        !usa_ocultos(&tag.expresion) && !tag.filtro.as_ref().is_some_and(usa_ocultos)
    }

    /// Rechaza buscar por un campo o tag oculto, con el mismo mensaje que
    /// si no existiera.
    pub fn comprobar(&self, t: &Tabla, sobre: Sobre<'_>) -> Result<(), ErrorApi> {
        if !self.restringida {
            return Ok(());
        }
        match sobre {
            Sobre::Campo(c) if !self.nombre_visible(t, c) => {
                Err(madriguera::Error::BusquedaInvalida(format!("no existe el campo {c}")).into())
            }
            Sobre::Tag(n) => {
                let oculto = t
                    .indice()?
                    .and_then(|i| i.tag(n).map(|tag| !self.tag_visible(t, tag)))
                    .unwrap_or(false);
                if oculto {
                    Err(madriguera::Error::BusquedaInvalida(format!("no existe el tag {n}")).into())
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        }
    }
}
