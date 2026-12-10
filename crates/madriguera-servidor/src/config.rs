//! Sección `[servidor]` del archivo de configuración.
//!
//! ```toml
//! [servidor]
//! escuchar = "0.0.0.0:8080"
//! tls = { certificado = "servidor.crt", clave = "servidor.key" }
//!
//! [[servidor.clientes]]
//! nombre = "laravel"
//! token_sha256 = "…"          # madriguera-servidor token --nombre laravel
//! fuentes = ["sisclin", "sislab"]
//! ```

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use madriguera::Configuracion;
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Debug, Deserialize)]
struct Archivo {
    servidor: Option<SeccionServidor>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeccionServidor {
    /// Dirección y puerto. Por omisión, solo este equipo.
    #[serde(default = "escuchar_por_omision")]
    pub escuchar: SocketAddr,
    /// Segundos sin uso tras los que se cierran los archivos de una tabla.
    /// En Windows, un archivo abierto impide a FoxPro usarlo en exclusiva
    /// (PACK, REINDEX), así que conviene que sea corto.
    #[serde(default = "cerrar_por_omision")]
    pub cerrar_inactivas_segundos: u64,
    /// Consultas que leen archivos a la vez; el resto espera.
    #[serde(default = "concurrentes_por_omision")]
    pub max_concurrentes: usize,
    /// Máximo de registros por respuesta.
    #[serde(default = "registros_por_omision")]
    pub max_registros: usize,
    /// Máximo de valores en una búsqueda múltiple.
    #[serde(default = "valores_por_omision")]
    pub max_valores: usize,
    pub tls: Option<Tls>,
    /// Solo se acepta si `escuchar` es una dirección de este equipo.
    #[serde(default)]
    pub sin_autenticacion: bool,
    #[serde(default)]
    pub clientes: Vec<Cliente>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    pub certificado: PathBuf,
    pub clave: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cliente {
    pub nombre: String,
    /// SHA-256 del token en hexadecimal. El token no se guarda.
    pub token_sha256: String,
    /// Fuentes a las que tiene acceso; `"*"` para todas.
    pub fuentes: Vec<String>,
}

fn escuchar_por_omision() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8080))
}
fn cerrar_por_omision() -> u64 {
    30
}
fn concurrentes_por_omision() -> usize {
    16
}
fn registros_por_omision() -> usize {
    10_000
}
fn valores_por_omision() -> usize {
    1_000
}

impl Default for SeccionServidor {
    fn default() -> Self {
        Self {
            escuchar: escuchar_por_omision(),
            cerrar_inactivas_segundos: cerrar_por_omision(),
            max_concurrentes: concurrentes_por_omision(),
            max_registros: registros_por_omision(),
            max_valores: valores_por_omision(),
            tls: None,
            sin_autenticacion: false,
            clientes: Vec::new(),
        }
    }
}

impl Cliente {
    pub fn puede(&self, fuente: &str) -> bool {
        self.fuentes.iter().any(|f| f == "*" || f == fuente)
    }
}

/// SHA-256 en hexadecimal.
pub fn sha256_hex(texto: &str) -> String {
    Sha256::digest(texto.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Compara sin cortar en el primer byte distinto.
fn iguales(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl SeccionServidor {
    /// Lee la sección `[servidor]` del mismo archivo que las fuentes.
    pub fn cargar(ruta: &Path, fuentes: &Configuracion) -> Result<Self, String> {
        let texto = std::fs::read_to_string(ruta)
            .map_err(|e| format!("no se pudo leer {}: {e}", ruta.display()))?;
        let base = ruta.parent().unwrap_or_else(|| Path::new("."));
        Self::desde_toml(&texto, base, fuentes)
    }

    pub fn desde_toml(texto: &str, base: &Path, fuentes: &Configuracion) -> Result<Self, String> {
        let archivo: Archivo =
            toml::from_str(texto).map_err(|e| format!("sección [servidor]: {e}"))?;
        let mut s = archivo.servidor.unwrap_or_default();
        if let Some(tls) = &mut s.tls {
            for r in [&mut tls.certificado, &mut tls.clave] {
                if r.is_relative() {
                    *r = base.join(&*r);
                }
            }
        }
        s.validar(fuentes)?;
        Ok(s)
    }

    pub fn validar(&self, fuentes: &Configuracion) -> Result<(), String> {
        let local = self.escuchar.ip().is_loopback();
        if self.sin_autenticacion && !local {
            return Err(format!(
                "sin_autenticacion solo se permite escuchando en este equipo (127.0.0.1), \
                 no en {}",
                self.escuchar
            ));
        }
        if !self.sin_autenticacion && self.clientes.is_empty() {
            return Err(
                "no hay clientes en [[servidor.clientes]]: crear un token con \
                 `madriguera-servidor token --nombre <cliente>`"
                    .into(),
            );
        }
        if self.max_concurrentes == 0 || self.max_registros == 0 || self.max_valores == 0 {
            return Err(
                "max_concurrentes, max_registros y max_valores deben ser mayores que 0".into(),
            );
        }
        let mut nombres = HashSet::new();
        let mut hashes = HashSet::new();
        for c in &self.clientes {
            if !nombres.insert(c.nombre.as_str()) {
                return Err(format!("cliente repetido: {}", c.nombre));
            }
            let h = c.token_sha256.to_ascii_lowercase();
            if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(format!(
                    "cliente {}: token_sha256 debe tener 64 caracteres hexadecimales",
                    c.nombre
                ));
            }
            if !hashes.insert(h) {
                return Err(format!("cliente {}: token repetido", c.nombre));
            }
            if c.fuentes.is_empty() {
                return Err(format!("cliente {}: sin fuentes", c.nombre));
            }
            for f in &c.fuentes {
                if f != "*" && fuentes.fuente(f).is_err() {
                    return Err(format!("cliente {}: la fuente {f} no existe", c.nombre));
                }
            }
        }
        Ok(())
    }

    /// Cliente dueño de un token, si alguno.
    pub fn autenticar(&self, token: &str) -> Option<&Cliente> {
        let h = sha256_hex(token);
        let mut encontrado = None;
        // Se comparan todos, sin salir antes.
        for c in &self.clientes {
            if iguales(h.as_bytes(), c.token_sha256.to_ascii_lowercase().as_bytes()) {
                encontrado = Some(c);
            }
        }
        encontrado
    }
}

/// Token nuevo: 32 bytes aleatorios del sistema en hexadecimal.
pub fn token_nuevo() -> Result<String, String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("sin fuente de aleatoriedad: {e}"))?;
    Ok(format!(
        "mdg_{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    ))
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn fuentes() -> Configuracion {
        Configuracion::desde_toml("[fuentes.a]\nruta = \"/tmp/a\"\n", Path::new("/")).unwrap()
    }

    fn cargar(texto: &str) -> Result<SeccionServidor, String> {
        SeccionServidor::desde_toml(texto, Path::new("/"), &fuentes())
    }

    #[test]
    fn exige_clientes_salvo_en_local() {
        assert!(cargar("").unwrap_err().contains("no hay clientes"));
        assert!(cargar("[servidor]\nsin_autenticacion = true\n").is_ok());
        let e = cargar("[servidor]\nescuchar = \"0.0.0.0:80\"\nsin_autenticacion = true\n")
            .unwrap_err();
        assert!(e.contains("solo se permite"), "{e}");
    }

    #[test]
    fn clientes_y_tokens() {
        let token = token_nuevo().unwrap();
        let texto = format!(
            "[servidor]\n[[servidor.clientes]]\nnombre = \"x\"\ntoken_sha256 = \"{}\"\nfuentes = [\"a\"]\n",
            sha256_hex(&token).to_uppercase()
        );
        let s = cargar(&texto).unwrap();
        assert_eq!(s.autenticar(&token).unwrap().nombre, "x");
        assert!(s.autenticar("otro").is_none());
        assert!(s.clientes[0].puede("a") && !s.clientes[0].puede("b"));

        let malo = texto.replace("[\"a\"]", "[\"zz\"]");
        assert!(cargar(&malo).unwrap_err().contains("no existe"));
        let corto = "[servidor]\n[[servidor.clientes]]\nnombre = \"x\"\ntoken_sha256 = \"abc\"\nfuentes = [\"*\"]\n".to_string();
        assert!(cargar(&corto).unwrap_err().contains("64"));
        assert!(cargar("[servidor]\nsin_autenticacion = true\notra = 1\n").is_err());
    }

    #[test]
    fn tokens_distintos() {
        let a = token_nuevo().unwrap();
        assert_ne!(a, token_nuevo().unwrap());
        assert_eq!(a.len(), 4 + 64);
    }
}
