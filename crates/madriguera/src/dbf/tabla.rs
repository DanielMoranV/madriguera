//! Lectura de tablas DBF.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;

use super::cabecera::{Cabecera, Campo, ErrorCabecera, TipoCampo};
use super::valor::Valor;
use crate::cdx::Control;
use crate::codepage::Codepage;
use crate::error::{Error, Resultado};
use crate::es::{resolver_hermano, Archivo, Firma, Origen};
use crate::memo::{ArchivoMemo, LecturaMemo, VentanasMemo, LIMITE_MEMO_POR_OMISION};

/// Byte de borrado: registro activo.
pub const BANDERA_ACTIVO: u8 = b' ';
/// Byte de borrado: registro borrado lógicamente (`DELETE`).
pub const BANDERA_BORRADO: u8 = b'*';
/// Marcador de fin de archivo que escribe FoxPro.
pub const MARCA_EOF: u8 = 0x1A;

/// Bytes que se piden por cada lectura al recorrer una tabla. Sobre SMB lo que
/// cuesta es cada viaje de ida y vuelta, no el volumen.
const BYTES_POR_LECTURA: usize = 256 * 1024;

/// Cómo se determina cuántos registros tiene la tabla.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConteoRegistros {
    /// Por el tamaño del archivo: `(tamaño - cabecera) / longitud_registro`.
    ///
    /// Es la opción por omisión porque la cabecera no es fiable: hay tablas
    /// reales con registros válidos después de un `0x1A` intermedio, y una
    /// librería que confía en la cabecera se detiene antes (en una tabla de
    /// producción, 88.583 de 218.318 registros).
    #[default]
    Fisico,
    /// Lo que declara la cabecera (comportamiento de la mayoría de librerías).
    Cabecera,
}

/// Qué espacios se quitan de los campos de carácter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Recorte {
    Ninguno,
    /// Solo los de relleno a la derecha (lo que hace FoxPro con `TRIM()`).
    /// Los espacios a la izquierda pueden ser significativos en códigos.
    #[default]
    Derecha,
    /// Ambos lados (`ALLTRIM()`).
    Ambos,
}

/// Opciones de apertura de una tabla.
#[derive(Debug, Clone)]
pub struct OpcionesApertura {
    /// Fuerza una codepage, ignorando la marca de la cabecera.
    pub codepage: Option<Codepage>,
    /// Codepage a usar si la cabecera no trae marca (byte 29 = 0).
    pub codepage_por_omision: Codepage,
    pub conteo: ConteoRegistros,
    pub recorte: Recorte,
    /// Abrir el archivo memo si existe.
    pub abrir_memo: bool,
    pub limite_memo: usize,
}

impl Default for OpcionesApertura {
    fn default() -> Self {
        Self {
            codepage: None,
            codepage_por_omision: Codepage::POR_OMISION,
            conteo: ConteoRegistros::Fisico,
            recorte: Recorte::Derecha,
            abrir_memo: true,
            limite_memo: LIMITE_MEMO_POR_OMISION,
        }
    }
}

/// Campos visibles de una tabla y su búsqueda por nombre.
#[derive(Debug)]
pub struct Esquema {
    campos: Vec<Campo>,
    por_nombre: HashMap<String, usize>,
}

impl Esquema {
    fn nuevo(campos: Vec<Campo>) -> Self {
        let por_nombre = campos
            .iter()
            .enumerate()
            .map(|(i, c)| (c.nombre.clone(), i))
            .collect();
        Self { campos, por_nombre }
    }
    pub fn campos(&self) -> &[Campo] {
        &self.campos
    }
    /// Posición de un campo por nombre, sin distinguir mayúsculas.
    pub fn posicion(&self, nombre: &str) -> Option<usize> {
        self.por_nombre.get(&nombre.to_ascii_uppercase()).copied()
    }
}

/// Un registro leído.
#[derive(Debug, Clone)]
pub struct Registro {
    /// Número de registro físico (`RECNO()`), empezando en 1.
    pub numero: u32,
    pub borrado: bool,
    /// Byte de borrado tal como está en disco. Normalmente `' '` o `'*'`;
    /// `0x1A` indica un marcador de fin de archivo intermedio con un registro
    /// válido detrás, y se trata como activo.
    pub bandera: u8,
    /// Valores de los campos visibles, en el orden de [`Esquema::campos`].
    pub valores: Vec<Valor>,
    esquema: Arc<Esquema>,
}

impl Registro {
    pub fn valor(&self, nombre: &str) -> Option<&Valor> {
        self.esquema.posicion(nombre).map(|i| &self.valores[i])
    }
    pub fn esquema(&self) -> &Esquema {
        &self.esquema
    }
    /// Pares (nombre, valor).
    pub fn pares(&self) -> impl Iterator<Item = (&str, &Valor)> {
        self.esquema
            .campos
            .iter()
            .map(|c| c.nombre.as_str())
            .zip(self.valores.iter())
    }
}

/// Resumen del estado físico de una tabla.
#[derive(Debug, Clone)]
pub struct Diagnostico {
    pub registros_cabecera: u32,
    pub registros_fisicos: u32,
    /// Bytes al final que no completan un registro (normalmente 1: el `0x1A`).
    pub bytes_sobrantes: u64,
    pub termina_con_eof: bool,
    pub ruta_memo: Option<PathBuf>,
    pub ruta_cdx: Option<PathBuf>,
    pub anomalias: Vec<String>,
}

impl Diagnostico {
    /// La cabecera y el tamaño del archivo coinciden.
    pub fn consistente(&self) -> bool {
        self.registros_cabecera == self.registros_fisicos
    }
}

/// Tabla DBF abierta en solo lectura.
///
/// La tabla toma una «foto» al abrirse: el número de registros queda fijo
/// hasta llamar a [`Tabla::refrescar`]. Si otro proceso añade registros
/// mientras se recorre, no aparecen a mitad de recorrido.
pub struct Tabla {
    origen: Arc<dyn Origen>,
    cabecera: Cabecera,
    esquema: Arc<Esquema>,
    /// Índices en `cabecera.campos` de los campos visibles.
    indices_visibles: Vec<usize>,
    codepage: Codepage,
    memo: Option<ArchivoMemo>,
    opciones: OpcionesApertura,
    firma: Firma,
    total: u32,
    diagnostico: Diagnostico,
    /// Índice abierto en la primera búsqueda. `ArchivoCdx` detecta por sí
    /// mismo los cambios del archivo, así que se puede reutilizar.
    pub(crate) indice: std::sync::Mutex<Option<Arc<crate::indice::Indice>>>,
}

impl std::fmt::Debug for Tabla {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tabla")
            .field("ruta", &self.origen.ruta())
            .field("total", &self.total)
            .finish()
    }
}

impl Tabla {
    /// Abre una tabla con las opciones por omisión.
    pub fn abrir(ruta: impl AsRef<Path>) -> Resultado<Self> {
        Self::abrir_con(ruta, OpcionesApertura::default())
    }

    /// Abre una tabla del disco (local o carpeta compartida).
    pub fn abrir_con(ruta: impl AsRef<Path>, opciones: OpcionesApertura) -> Resultado<Self> {
        let origen: Arc<dyn Origen> = Arc::new(Archivo::abrir(ruta.as_ref())?);
        Self::abrir_sobre(origen, opciones)
    }

    /// Como [`Tabla::abrir_con`], sobre un origen ya abierto: busca el memo y
    /// el `.cdx` junto a la ruta del origen.
    pub(crate) fn abrir_sobre(
        origen: Arc<dyn Origen>,
        opciones: OpcionesApertura,
    ) -> Resultado<Self> {
        let ruta = origen.ruta().to_path_buf();
        let ruta = ruta.as_path();
        let ruta_memo = if opciones.abrir_memo {
            let es_dbc = ruta
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("dbc"));
            if es_dbc {
                // El contenedor de base de datos guarda sus memos en `.dct`.
                resolver_hermano(ruta, "dct")?
            } else {
                match resolver_hermano(ruta, "fpt")? {
                    Some(p) => Some(p),
                    None => resolver_hermano(ruta, "dbt")?,
                }
            }
        } else {
            None
        };
        let memo = match &ruta_memo {
            Some(p) => {
                let mut m = ArchivoMemo::abrir(p)?;
                m.limite = opciones.limite_memo;
                Some(m)
            }
            None => None,
        };
        let ruta_cdx = resolver_hermano(ruta, "cdx")?;
        Self::desde_origenes(origen, memo, ruta_cdx, opciones)
    }

    /// Construye la tabla sobre orígenes ya abiertos (útil para otros
    /// transportes o pruebas).
    pub fn desde_origenes(
        origen: Arc<dyn Origen>,
        memo: Option<ArchivoMemo>,
        ruta_cdx: Option<PathBuf>,
        opciones: OpcionesApertura,
    ) -> Resultado<Self> {
        let firma = origen.firma()?;
        let cabecera = leer_cabecera(origen.as_ref(), firma.tamano)?;

        let codepage = opciones
            .codepage
            .or_else(|| cabecera.codepage())
            .unwrap_or(opciones.codepage_por_omision);

        let mut anomalias = cabecera.anomalias.clone();
        if cabecera.marca_codepage != 0 && cabecera.codepage().is_none() {
            anomalias.push(format!(
                "marca de codepage 0x{:02X} no reconocida; se usa {codepage}",
                cabecera.marca_codepage
            ));
        }
        let usa_memo = cabecera.campos.iter().any(|c| c.tipo.usa_memo());
        if usa_memo && memo.is_none() && opciones.abrir_memo {
            anomalias.push("hay campos memo pero no se encontró el archivo memo".into());
        }
        if cabecera.tiene_cdx() && ruta_cdx.is_none() {
            anomalias.push("la cabecera indica CDX pero no se encontró el archivo .cdx".into());
        }
        if let Some(m) = &memo {
            anomalias.extend(m.anomalias.iter().cloned());
        }

        let indices_visibles: Vec<usize> = cabecera
            .campos
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.es_sistema())
            .map(|(i, _)| i)
            .collect();
        let esquema = Arc::new(Esquema::nuevo(
            indices_visibles
                .iter()
                .map(|&i| cabecera.campos[i].clone())
                .collect(),
        ));

        let (registros_fisicos, bytes_sobrantes) = contar_fisicos(&cabecera, firma.tamano);
        let termina_con_eof = if bytes_sobrantes > 0 {
            let mut b = [0u8; 1];
            origen.leer_exacto(firma.tamano - 1, &mut b)?;
            b[0] == MARCA_EOF
        } else {
            false
        };
        if registros_fisicos > cabecera.registros_cabecera {
            anomalias.push(format!(
                "hay {} registros después de los {} que declara la cabecera",
                registros_fisicos - cabecera.registros_cabecera,
                cabecera.registros_cabecera
            ));
        } else if registros_fisicos < cabecera.registros_cabecera {
            anomalias.push(format!(
                "la cabecera declara {} registros pero el archivo solo tiene {} completos",
                cabecera.registros_cabecera, registros_fisicos
            ));
        }
        let total = match opciones.conteo {
            ConteoRegistros::Fisico => registros_fisicos,
            ConteoRegistros::Cabecera => cabecera.registros_cabecera.min(registros_fisicos),
        };

        let diagnostico = Diagnostico {
            registros_cabecera: cabecera.registros_cabecera,
            registros_fisicos,
            bytes_sobrantes,
            termina_con_eof,
            ruta_memo: memo.as_ref().map(|m| m.ruta().to_path_buf()),
            ruta_cdx,
            anomalias,
        };

        Ok(Self {
            origen,
            cabecera,
            esquema,
            indices_visibles,
            codepage,
            memo,
            opciones,
            firma,
            total,
            diagnostico,
            indice: std::sync::Mutex::new(None),
        })
    }

    /// Opciones con las que se abrió la tabla.
    pub fn opciones(&self) -> &OpcionesApertura {
        &self.opciones
    }

    pub fn ruta(&self) -> &Path {
        self.origen.ruta()
    }
    pub fn cabecera(&self) -> &Cabecera {
        &self.cabecera
    }
    pub fn esquema(&self) -> &Esquema {
        &self.esquema
    }
    pub fn codepage(&self) -> Codepage {
        self.codepage
    }
    pub fn diagnostico(&self) -> &Diagnostico {
        &self.diagnostico
    }
    /// Número de registros físicos de la foto actual (incluye borrados).
    pub fn len(&self) -> u32 {
        self.total
    }
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// Indica si el archivo cambió desde que se abrió o se refrescó.
    pub fn cambio(&self) -> Resultado<bool> {
        Ok(self.origen.firma()? != self.firma)
    }

    /// Toma una foto nueva: recalcula el número de registros. Devuelve `true`
    /// si el archivo había cambiado. La estructura de campos no se relee.
    pub fn refrescar(&mut self) -> Resultado<bool> {
        let firma = self.origen.firma()?;
        if firma == self.firma {
            return Ok(false);
        }
        let (fisicos, _) = contar_fisicos(&self.cabecera, firma.tamano);
        self.total = match self.opciones.conteo {
            ConteoRegistros::Fisico => fisicos,
            ConteoRegistros::Cabecera => {
                let mut b = [0u8; 4];
                self.origen.leer_exacto(4, &mut b)?;
                u32::from_le_bytes(b).min(fisicos)
            }
        };
        self.firma = firma;
        Ok(true)
    }

    /// Lee un registro por número (base 1, como `RECNO()`).
    pub fn registro(&self, numero: u32) -> Resultado<Registro> {
        self.validar_numero(numero)?;
        let lr = self.cabecera.longitud_registro;
        let mut buf = vec![0u8; lr];
        self.origen.leer_exacto(self.offset(numero), &mut buf)?;
        self.decodificar(numero, &buf)
    }

    /// Lee varios registros por número. Agrupa los consecutivos en una sola
    /// lectura para minimizar viajes por la red. Devuelve los registros
    /// ordenados por número y sin duplicados.
    pub fn registros(&self, numeros: &[u32]) -> Resultado<Vec<Registro>> {
        let crudos = self.crudos(numeros)?;
        let ventanas = self.precargar_memos(crudos.iter().map(|(_, b)| b.as_slice()))?;
        crudos
            .iter()
            .map(|(n, bytes)| self.decodificar_con(*n, bytes, &ventanas))
            .collect()
    }

    /// Lee de una vez los memos visibles de un lote de registros crudos.
    fn precargar_memos<'b>(
        &self,
        registros: impl Iterator<Item = &'b [u8]>,
    ) -> Resultado<VentanasMemo> {
        let Some(memo) = &self.memo else {
            return Ok(VentanasMemo::default());
        };
        let campos: Vec<&Campo> = self
            .indices_visibles
            .iter()
            .map(|&i| &self.cabecera.campos[i])
            .filter(|c| c.tipo.usa_memo())
            .collect();
        if campos.is_empty() {
            return Ok(VentanasMemo::default());
        }
        let mut bloques = Vec::new();
        for bytes in registros {
            for c in &campos {
                if let Some(Ok(b)) = bytes
                    .get(c.desplazamiento..c.desplazamiento + c.longitud)
                    .map(bloque_memo)
                {
                    bloques.push(b);
                }
            }
        }
        memo.precargar(&bloques)
    }

    /// Como [`Tabla::registros`], pero devuelve los bytes sin decodificar.
    pub fn crudos(&self, numeros: &[u32]) -> Resultado<Vec<(u32, Vec<u8>)>> {
        let mut nums: Vec<u32> = numeros.to_vec();
        nums.sort_unstable();
        nums.dedup();
        for &n in &nums {
            self.validar_numero(n)?;
        }
        let lr = self.cabecera.longitud_registro;
        let max_grupo = (BYTES_POR_LECTURA / lr).max(1);
        let mut resultado = Vec::with_capacity(nums.len());
        let mut i = 0;
        while i < nums.len() {
            let inicio = nums[i];
            let mut j = i + 1;
            while j < nums.len() && nums[j] == nums[j - 1] + 1 && j - i < max_grupo {
                j += 1;
            }
            let cantidad = j - i;
            let mut buf = vec![0u8; cantidad * lr];
            self.origen.leer_exacto(self.offset(inicio), &mut buf)?;
            for (k, trozo) in buf.chunks_exact(lr).enumerate() {
                resultado.push((inicio + k as u32, trozo.to_vec()));
            }
            i = j;
        }
        Ok(resultado)
    }

    /// Recorre los bytes crudos de todos los registros, en orden físico.
    pub fn recorrer_crudo(
        &self,
        visitar: &mut dyn FnMut(u32, &[u8]) -> Resultado<Control>,
    ) -> Resultado<()> {
        let lr = self.cabecera.longitud_registro;
        let por_lectura = (BYTES_POR_LECTURA / lr).max(1) as u32;
        let mut buf = Vec::new();
        let mut siguiente = 1u32;
        while siguiente <= self.total {
            let cantidad = por_lectura.min(self.total - siguiente + 1);
            buf.resize(cantidad as usize * lr, 0);
            self.origen.leer_exacto(self.offset(siguiente), &mut buf)?;
            for (k, trozo) in buf.chunks_exact(lr).enumerate() {
                if visitar(siguiente + k as u32, trozo)? == Control::Parar {
                    return Ok(());
                }
            }
            siguiente += cantidad;
        }
        Ok(())
    }

    /// Recorre la tabla en orden físico.
    pub fn recorrer(&self) -> Recorrido<'_> {
        Recorrido {
            tabla: self,
            siguiente: 1,
            fin: self.total,
            incluir_borrados: true,
            buffer: Vec::new(),
            primero_en_buffer: 0,
            en_buffer: 0,
            memos: VentanasMemo::default(),
        }
    }

    fn validar_numero(&self, numero: u32) -> Resultado<()> {
        if numero == 0 || numero > self.total {
            return Err(Error::RegistroFueraDeRango {
                numero,
                total: self.total,
            });
        }
        Ok(())
    }

    /// Posición del registro `numero` en el archivo.
    pub(crate) fn offset(&self, numero: u32) -> u64 {
        self.cabecera.longitud_cabecera as u64
            + (numero as u64 - 1) * self.cabecera.longitud_registro as u64
    }

    /// Decodifica los bytes crudos de un registro.
    pub fn decodificar(&self, numero: u32, bytes: &[u8]) -> Resultado<Registro> {
        self.decodificar_con(numero, bytes, &VentanasMemo::default())
    }

    /// Como [`Tabla::decodificar`], con los memos del lote ya leídos.
    fn decodificar_con(
        &self,
        numero: u32,
        bytes: &[u8],
        ventanas: &VentanasMemo,
    ) -> Resultado<Registro> {
        let bandera = bytes[0];
        let nullflags = self.cabecera.indice_nullflags.map(|i| {
            let c = &self.cabecera.campos[i];
            &bytes[c.desplazamiento..c.desplazamiento + c.longitud]
        });
        let mut valores = Vec::with_capacity(self.indices_visibles.len());
        for &i in &self.indices_visibles {
            let campo = &self.cabecera.campos[i];
            let fin = campo.desplazamiento + campo.longitud;
            let crudo = if fin <= bytes.len() {
                &bytes[campo.desplazamiento..fin]
            } else {
                // Cabecera inconsistente: el campo se sale del registro.
                valores.push(Valor::Invalido {
                    bruto: Vec::new(),
                    motivo: "el campo sobrepasa la longitud del registro".into(),
                });
                continue;
            };
            valores.push(self.decodificar_campo(campo, crudo, nullflags, ventanas)?);
        }
        Ok(Registro {
            numero,
            borrado: bandera == BANDERA_BORRADO,
            bandera,
            valores,
            esquema: Arc::clone(&self.esquema),
        })
    }

    fn decodificar_campo(
        &self,
        campo: &Campo,
        crudo: &[u8],
        nullflags: Option<&[u8]>,
        ventanas: &VentanasMemo,
    ) -> Resultado<Valor> {
        if let (Some(bit), Some(flags)) = (campo.bit_nulo, nullflags) {
            if bit_activo(flags, bit) {
                return Ok(Valor::Nulo);
            }
        }
        let invalido = |motivo: &str| Valor::Invalido {
            bruto: crudo.to_vec(),
            motivo: motivo.to_string(),
        };
        Ok(match campo.tipo {
            TipoCampo::Caracter => {
                if campo.es_binario() {
                    Valor::Binario(crudo.to_vec())
                } else {
                    Valor::Texto(self.texto(crudo))
                }
            }
            TipoCampo::Numerico | TipoCampo::Flotante => decodificar_numero(crudo),
            TipoCampo::Entero => match <[u8; 4]>::try_from(crudo) {
                Ok(b) => Valor::Entero(i32::from_le_bytes(b)),
                Err(_) => invalido("un entero debe ocupar 4 bytes"),
            },
            TipoCampo::Doble => match <[u8; 8]>::try_from(crudo) {
                Ok(b) => Valor::Doble(f64::from_le_bytes(b)),
                Err(_) => invalido("un doble debe ocupar 8 bytes"),
            },
            TipoCampo::Moneda => match <[u8; 8]>::try_from(crudo) {
                Ok(b) => Valor::Moneda(Decimal::new(i64::from_le_bytes(b), 4)),
                Err(_) => invalido("un campo moneda debe ocupar 8 bytes"),
            },
            TipoCampo::Fecha => decodificar_fecha(crudo),
            TipoCampo::FechaHora => decodificar_fecha_hora(crudo),
            TipoCampo::Logico => match crudo.first() {
                Some(b'T' | b't' | b'Y' | b'y') => Valor::Logico(true),
                Some(b'F' | b'f' | b'N' | b'n') => Valor::Logico(false),
                Some(b' ' | b'?' | 0) | None => Valor::Vacio,
                Some(_) => invalido("valor lógico no reconocido"),
            },
            TipoCampo::Memo | TipoCampo::General | TipoCampo::Blob => {
                self.decodificar_memo(campo, crudo, ventanas)?
            }
            TipoCampo::Varchar | TipoCampo::Varbinary => {
                let largo = match (campo.bit_variable, nullflags) {
                    (Some(bit), Some(flags)) if bit_activo(flags, bit) => crudo
                        .last()
                        .map(|&b| b as usize)
                        .unwrap_or(0)
                        .min(crudo.len()),
                    _ => crudo.len(),
                };
                let datos = &crudo[..largo];
                if campo.tipo == TipoCampo::Varbinary || campo.es_binario() {
                    Valor::Binario(datos.to_vec())
                } else {
                    Valor::Texto(self.codepage.decodificar(datos))
                }
            }
            TipoCampo::NullFlags => Valor::Binario(crudo.to_vec()),
            TipoCampo::Desconocido(t) => {
                invalido(&format!("tipo de campo desconocido '{}'", t as char))
            }
        })
    }

    /// Archivo memo abierto, si la tabla tiene uno.
    pub fn archivo_memo(&self) -> Option<&ArchivoMemo> {
        self.memo.as_ref()
    }

    /// Bytes de un memo sin decodificar, a partir de los bytes crudos del
    /// registro. `None` si el campo está vacío. Un puntero o bloque dañado, o
    /// la falta del archivo memo, es un error.
    pub fn memo_crudo(&self, registro: &[u8], campo: &str) -> Resultado<Option<Vec<u8>>> {
        let campo = self
            .cabecera
            .campos
            .iter()
            .find(|c| c.nombre.eq_ignore_ascii_case(campo) && c.tipo.usa_memo())
            .ok_or_else(|| Error::BusquedaInvalida(format!("{campo} no es un campo memo")))?;
        let crudo = registro
            .get(campo.desplazamiento..campo.desplazamiento + campo.longitud)
            .ok_or_else(|| Error::BusquedaInvalida("registro más corto que el campo".into()))?;
        let invalido = |motivo: String| Error::MemoInvalido {
            ruta: self.ruta().to_path_buf(),
            motivo: format!("campo {}: {motivo}", campo.nombre),
        };
        let bloque = bloque_memo(crudo).map_err(invalido)?;
        if bloque == 0 {
            return Ok(None);
        }
        let Some(memo) = &self.memo else {
            return Err(invalido("no hay archivo memo".into()));
        };
        match memo.leer(bloque)? {
            LecturaMemo::Vacio => Ok(None),
            LecturaMemo::Invalido(m) => Err(invalido(m)),
            LecturaMemo::Contenido(m) => Ok(Some(m.datos)),
        }
    }

    fn decodificar_memo(
        &self,
        campo: &Campo,
        crudo: &[u8],
        ventanas: &VentanasMemo,
    ) -> Resultado<Valor> {
        let invalido = |motivo: String| Valor::Invalido {
            bruto: crudo.to_vec(),
            motivo,
        };
        let bloque = match bloque_memo(crudo) {
            Ok(b) => b,
            Err(m) => return Ok(invalido(m)),
        };
        if bloque == 0 {
            return Ok(Valor::Vacio);
        }
        let Some(memo) = &self.memo else {
            return Ok(invalido(format!(
                "el campo apunta al bloque {bloque} pero no hay archivo memo"
            )));
        };
        Ok(match memo.leer_con(bloque, ventanas)? {
            LecturaMemo::Vacio => Valor::Vacio,
            LecturaMemo::Invalido(m) => invalido(m),
            LecturaMemo::Contenido(m) => {
                if campo.tipo == TipoCampo::Memo && !campo.es_binario() {
                    Valor::Texto(self.codepage.decodificar(&m.datos))
                } else {
                    Valor::Binario(m.datos)
                }
            }
        })
    }

    fn texto(&self, crudo: &[u8]) -> String {
        let es_relleno = |b: &u8| *b == b' ' || *b == 0;
        let fin = match self.opciones.recorte {
            Recorte::Ninguno => crudo.len(),
            _ => crudo
                .iter()
                .rposition(|b| !es_relleno(b))
                .map_or(0, |p| p + 1),
        };
        let inicio = match self.opciones.recorte {
            Recorte::Ambos => crudo[..fin]
                .iter()
                .position(|b| !es_relleno(b))
                .unwrap_or(fin),
            _ => 0,
        };
        self.codepage.decodificar(&crudo[inicio..fin])
    }
}

/// Iterador sobre los registros en orden físico. Lee por bloques.
pub struct Recorrido<'a> {
    tabla: &'a Tabla,
    siguiente: u32,
    fin: u32,
    incluir_borrados: bool,
    buffer: Vec<u8>,
    primero_en_buffer: u32,
    en_buffer: u32,
    /// Memos de los registros del buffer, leídos con ellos.
    memos: VentanasMemo,
}

impl Recorrido<'_> {
    /// Omite los registros borrados lógicamente.
    pub fn sin_borrados(mut self) -> Self {
        self.incluir_borrados = false;
        self
    }
    /// Empieza en el registro `numero` (base 1).
    pub fn desde(mut self, numero: u32) -> Self {
        self.siguiente = numero.max(1);
        self
    }
    /// Termina en el registro `numero` (inclusive).
    pub fn hasta(mut self, numero: u32) -> Self {
        self.fin = self.fin.min(numero);
        self
    }

    fn cargar(&mut self) -> Resultado<()> {
        let lr = self.tabla.cabecera.longitud_registro;
        let por_lectura = (BYTES_POR_LECTURA / lr).max(1) as u32;
        let cantidad = por_lectura.min(self.fin - self.siguiente + 1);
        self.buffer.resize(cantidad as usize * lr, 0);
        self.tabla
            .origen
            .leer_exacto(self.tabla.offset(self.siguiente), &mut self.buffer)?;
        self.primero_en_buffer = self.siguiente;
        self.en_buffer = cantidad;
        let borrados = self.incluir_borrados;
        self.memos = self.tabla.precargar_memos(
            self.buffer
                .chunks_exact(lr)
                .filter(|r| borrados || r[0] != BANDERA_BORRADO),
        )?;
        Ok(())
    }
}

impl Iterator for Recorrido<'_> {
    type Item = Resultado<Registro>;

    fn next(&mut self) -> Option<Self::Item> {
        let lr = self.tabla.cabecera.longitud_registro;
        loop {
            if self.siguiente > self.fin {
                return None;
            }
            let fuera = self.siguiente < self.primero_en_buffer
                || self.siguiente >= self.primero_en_buffer + self.en_buffer;
            if fuera {
                if let Err(e) = self.cargar() {
                    self.siguiente = self.fin + 1;
                    return Some(Err(e));
                }
            }
            let numero = self.siguiente;
            self.siguiente += 1;
            let i = (numero - self.primero_en_buffer) as usize * lr;
            let bytes = &self.buffer[i..i + lr];
            if !self.incluir_borrados && bytes[0] == BANDERA_BORRADO {
                continue;
            }
            return Some(self.tabla.decodificar_con(numero, bytes, &self.memos));
        }
    }
}

fn leer_cabecera(origen: &dyn Origen, tamano: u64) -> Resultado<Cabecera> {
    let ruta = origen.ruta().to_path_buf();
    let mut pedir = (tamano as usize).min(8192);
    loop {
        let mut buf = vec![0u8; pedir];
        let leidos = origen.leer_en(0, &mut buf)?;
        buf.truncate(leidos);
        match Cabecera::interpretar(&buf) {
            Ok(c) => return Ok(c),
            Err(ErrorCabecera::Corta { necesarios }) => {
                if necesarios <= leidos || necesarios as u64 > tamano {
                    return Err(Error::CabeceraInvalida {
                        ruta,
                        motivo: format!(
                            "el archivo tiene {tamano} bytes y la cabecera necesita {necesarios}"
                        ),
                    });
                }
                pedir = necesarios;
            }
            Err(ErrorCabecera::Invalida(motivo)) => {
                return Err(Error::CabeceraInvalida { ruta, motivo })
            }
        }
    }
}

fn contar_fisicos(cabecera: &Cabecera, tamano: u64) -> (u32, u64) {
    let datos = tamano.saturating_sub(cabecera.longitud_cabecera as u64);
    let lr = cabecera.longitud_registro as u64;
    ((datos / lr).min(u32::MAX as u64) as u32, datos % lr)
}

/// Número de bloque de un campo memo. VFP lo guarda en 4 bytes binarios;
/// dBase y FoxPro 2 en 10 dígitos ASCII. 0 es vacío.
fn bloque_memo(crudo: &[u8]) -> Result<u32, String> {
    if crudo.len() == 4 {
        return Ok(u32::from_le_bytes([crudo[0], crudo[1], crudo[2], crudo[3]]));
    }
    let texto = String::from_utf8_lossy(crudo);
    let texto = texto.trim_matches(|c: char| c == ' ' || c == '\0');
    if texto.is_empty() {
        return Ok(0);
    }
    texto
        .parse::<u32>()
        .map_err(|_| "puntero de memo no numérico".to_string())
}

pub(crate) fn bit_activo(flags: &[u8], bit: usize) -> bool {
    flags
        .get(bit / 8)
        .is_some_and(|byte| byte & (1 << (bit % 8)) != 0)
}

fn decodificar_numero(crudo: &[u8]) -> Valor {
    let texto = String::from_utf8_lossy(crudo);
    let t = texto.trim_matches(|c: char| c == ' ' || c == '\0');
    if t.is_empty() {
        return Valor::Vacio;
    }
    if t.contains('*') {
        // FoxPro escribe asteriscos cuando el valor no cabe en el campo.
        return Valor::Invalido {
            bruto: crudo.to_vec(),
            motivo: "desbordamiento numérico (asteriscos)".into(),
        };
    }
    // Algunas tablas antiguas usan coma decimal.
    let normalizado = t.replace(',', ".");
    match normalizado.parse::<Decimal>() {
        Ok(d) => Valor::Numero(d),
        Err(_) => match Decimal::from_scientific(&normalizado) {
            Ok(d) => Valor::Numero(d),
            Err(_) => Valor::Invalido {
                bruto: crudo.to_vec(),
                motivo: format!("número no válido: {t:?}"),
            },
        },
    }
}

pub(crate) fn decodificar_fecha(crudo: &[u8]) -> Valor {
    if crudo.iter().all(|&b| b == b' ' || b == 0 || b == b'0') {
        return Valor::Vacio;
    }
    let invalido = |motivo: &str| Valor::Invalido {
        bruto: crudo.to_vec(),
        motivo: motivo.to_string(),
    };
    if crudo.len() != 8 || !crudo.iter().all(u8::is_ascii_digit) {
        return invalido("fecha con caracteres no numéricos");
    }
    let n = |r: std::ops::Range<usize>| -> u32 {
        crudo[r]
            .iter()
            .fold(0, |acc, &d| acc * 10 + (d - b'0') as u32)
    };
    // VFP lee el año 0000 como 1900: es la fecha que pone en la clave del
    // índice (`docs/LECCIONES.md`, 31).
    let anio = match n(0..4) {
        0 => 1900,
        a => a as i32,
    };
    match NaiveDate::from_ymd_opt(anio, n(4..6), n(6..8)) {
        Some(f) => Valor::Fecha(f),
        None => invalido("fecha inexistente"),
    }
}

/// Día juliano del 1 de enero del año 1 d. C. menos uno (para chrono).
const DESFASE_JULIANO_CE: i64 = 1_721_425;
const MS_POR_DIA: i64 = 86_400_000;

fn decodificar_fecha_hora(crudo: &[u8]) -> Valor {
    let invalido = |motivo: &str| Valor::Invalido {
        bruto: crudo.to_vec(),
        motivo: motivo.to_string(),
    };
    let Ok(b) = <[u8; 8]>::try_from(crudo) else {
        return invalido("una fecha-hora debe ocupar 8 bytes");
    };
    if b.iter().all(|&x| x == 0 || x == b' ') {
        return Valor::Vacio;
    }
    let juliano = i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64;
    let ms = i32::from_le_bytes([b[4], b[5], b[6], b[7]]) as i64;
    if juliano == 0 {
        return Valor::Vacio;
    }
    let Ok(dias_ce) = i32::try_from(juliano - DESFASE_JULIANO_CE) else {
        return invalido("día juliano fuera de rango");
    };
    let Some(fecha) = NaiveDate::from_num_days_from_ce_opt(dias_ce) else {
        return invalido("día juliano fuera de rango");
    };
    if !(0..MS_POR_DIA).contains(&ms) {
        return invalido("milisegundos fuera del día");
    }
    // VFP guarda a menudo un milisegundo menos que la hora en segundos exactos
    // (08:30:15 → 30614999 ms; ver `docs/LECCIONES.md`, 20d): se lee como el
    // segundo siguiente. Al escribir se reproduce el mismo truncado.
    let ms = if ms % 1000 == 999 && ms + 1 < MS_POR_DIA {
        ms + 1
    } else {
        ms
    };
    let hora = NaiveTime::from_num_seconds_from_midnight_opt(
        (ms / 1000) as u32,
        ((ms % 1000) * 1_000_000) as u32,
    );
    match hora {
        Some(h) => Valor::FechaHora(fecha.and_time(h)),
        None => invalido("hora inválida"),
    }
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn el_anio_cero_es_1900_como_en_vfp() {
        let f = |s: &str| decodificar_fecha(s.as_bytes());
        assert_eq!(
            f("00001002"),
            Valor::Fecha(NaiveDate::from_ymd_opt(1900, 10, 2).unwrap())
        );
        assert_eq!(
            f("20151002"),
            Valor::Fecha(NaiveDate::from_ymd_opt(2015, 10, 2).unwrap())
        );
        assert_eq!(f("00000000"), Valor::Vacio);
        assert!(matches!(f("00001302"), Valor::Invalido { .. }));
    }
}
