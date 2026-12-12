//! Informe de una escritura en JSON y su anotación en un archivo de
//! auditoría (una línea JSON por escritura hecha). Lo comparten la línea de
//! comandos, la librería de Python y el servidor, para que todas dejen el
//! mismo rastro.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::error::{Error, Resultado};
use crate::escritura::{Alta, Cambio, Escritor};

impl Cambio {
    /// `{tabla, operacion, recno, aplicar, escrito, borrado: {antes, despues},
    /// cambios: {CAMPO: {antes, despues}}, cascada: [{tabla, recno}]}`, solo
    /// con los campos que cambian; `cascada`, los hijos dados de baja por la
    /// integridad referencial del DBC.
    pub fn informe(&self, tabla: &str, operacion: &str, aplicar: bool) -> Value {
        let cambios: Map<String, Value> = self
            .diferencias()
            .into_iter()
            .map(|(c, a, d)| (c.to_string(), json!({ "antes": a, "despues": d })))
            .collect();
        json!({
            "tabla": tabla,
            "operacion": operacion,
            "recno": self.numero,
            "aplicar": aplicar,
            "escrito": self.escrito,
            "borrado": { "antes": self.antes.borrado, "despues": self.despues.borrado },
            "cambios": cambios,
            "cascada": self
                .cascada
                .iter()
                .map(|b| json!({ "tabla": b.tabla, "recno": b.numero }))
                .collect::<Vec<_>>(),
        })
    }
}

impl Alta {
    /// `{tabla, operacion: "agregar", recno, aplicar, escrito, valores}`.
    pub fn informe(&self, tabla: &str, aplicar: bool) -> Value {
        let valores: Map<String, Value> = self
            .registro
            .pares()
            .map(|(c, v)| (c.to_string(), json!(v)))
            .collect();
        json!({
            "tabla": tabla,
            "operacion": "agregar",
            "recno": self.numero,
            "aplicar": aplicar,
            "escrito": self.escrito,
            "valores": valores,
        })
    }
}

impl Escritor {
    /// Qué se puede escribir en la tabla: `{tabla, cambios, bajas, recuperar,
    /// altas}`
    /// (`true` o `{"no": motivo}`), `obligatorios_alta`, `campos_libres` y
    /// `campos_bloqueados` (campo → motivo).
    pub fn escribible(&self) -> Value {
        let bloqueados = self.campos_bloqueados();
        let libres: Vec<&str> = if self.bloqueo_cambios().is_some() {
            Vec::new()
        } else {
            self.tabla()
                .esquema()
                .campos()
                .iter()
                .map(|c| c.nombre.as_str())
                .filter(|n| !bloqueados.contains_key(*n))
                .collect()
        };
        let permiso = |b: Option<&str>| b.map_or(json!(true), |m| json!({ "no": m }));
        json!({
            "tabla": self.tabla().ruta().display().to_string(),
            "cambios": permiso(self.bloqueo_cambios()),
            "bajas": permiso(self.bloqueo_bajas()),
            "recuperar": permiso(self.bloqueo_recuperar()),
            "cascada_bajas": self
                .cascada_bajas()
                .map(|c| format!("{} por {}", c.hija, c.expr_hija))
                .collect::<Vec<_>>(),
            "cascada_cambios": self
                .cascada_cambios()
                .map(|c| format!("{} por {}", c.hija, c.expr_hija))
                .collect::<Vec<_>>(),
            "altas": permiso(self.bloqueo_altas()),
            "obligatorios_alta": self.obligatorios_alta(),
            "campos_libres": libres,
            "campos_bloqueados": bloqueados,
        })
    }
}

/// Archivo JSONL donde se anota cada escritura hecha.
#[derive(Debug)]
pub struct Auditoria {
    ruta: PathBuf,
    /// Una línea entera por escritura aunque escriban varios hilos.
    cerrojo: Mutex<()>,
}

impl Auditoria {
    pub fn nueva(ruta: impl Into<PathBuf>) -> Self {
        Auditoria {
            ruta: ruta.into(),
            cerrojo: Mutex::new(()),
        }
    }

    pub fn ruta(&self) -> &Path {
        &self.ruta
    }

    /// Añade el informe con la fecha local (`fecha`) y, si se da, quién lo
    /// pidió (`cliente`).
    pub fn anotar(&self, informe: &Value, cliente: Option<&str>) -> Resultado<()> {
        let mut linea = informe.clone();
        if let Some(obj) = linea.as_object_mut() {
            obj.insert("fecha".into(), json!(chrono::Local::now().to_rfc3339()));
            if let Some(c) = cliente {
                obj.insert("cliente".into(), json!(c));
            }
        }
        let mut texto = serde_json::to_string(&linea).map_err(|e| self.error(e))?;
        texto.push('\n');
        let _guarda = self.cerrojo.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.ruta)
            .and_then(|mut f| f.write_all(texto.as_bytes()))
            .map_err(|e| self.error(e))
    }

    fn error(&self, e: impl std::fmt::Display) -> Error {
        Error::Auditoria {
            ruta: self.ruta.clone(),
            motivo: e.to_string(),
        }
    }
}
