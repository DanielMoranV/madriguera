//! Conversión a Arrow (`RecordBatch`), con la característica `arrow`.
//!
//! Tipos de columna:
//!
//! | DBF | Arrow |
//! |---|---|
//! | C, V | `Utf8` (`Binary` si es binario) |
//! | N, F | `Decimal128(longitud, decimales)` o `Float64` |
//! | Y | `Decimal128(19, 4)` o `Float64` |
//! | I | `Int32` |
//! | B | `Float64` |
//! | D | `Date32` |
//! | T | `Timestamp(ms)` |
//! | L | `Boolean` |
//! | M | `LargeUtf8` (`LargeBinary` si es binario) |
//! | G, W, Q | `LargeBinary` |
//!
//! Cada lote empieza con las columnas `_recno` (`UInt32`) y `_deleted`
//! (`Boolean`).

use std::sync::Arc;

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Date32Builder, Decimal128Builder, Float64Builder, Int32Builder,
    LargeBinaryBuilder, LargeStringBuilder, StringBuilder, TimestampMillisecondBuilder,
    UInt32Builder,
};
use arrow_array::{ArrayRef, RecordBatch, RecordBatchReader};
use arrow_schema::{ArrowError, DataType, Field, Schema, SchemaRef, TimeUnit};
use chrono::NaiveDate;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

use crate::dbf::{Campo, Registro, TipoCampo};
use crate::{Tabla, Valor};

pub use arrow_array;
pub use arrow_schema;

/// Tipo de las columnas N, F e Y.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Numericos {
    /// `Decimal128`, exacto.
    #[default]
    Decimal,
    /// `Float64`.
    Float,
}

/// Qué hacer con un valor que no se pudo decodificar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Invalidos {
    /// Se deja nulo.
    #[default]
    Nulo,
    /// El lote falla con el registro y el campo.
    Error,
}

/// Columnas y tipos de salida.
#[derive(Debug, Clone)]
pub struct OpcionesArrow {
    /// Índices en `Esquema::campos()` de las columnas elegidas.
    columnas: Vec<usize>,
    campos: Vec<Campo>,
    invalidos: Invalidos,
    tamano_lote: usize,
    esquema: SchemaRef,
}

impl OpcionesArrow {
    /// `columnas`: índices en `Esquema::campos()`; `None` para todas. Un
    /// índice fuera del esquema se ignora. `lote`: registros por lote
    /// (mínimo 1).
    pub fn nuevas(
        t: &Tabla,
        columnas: Option<&[usize]>,
        numericos: Numericos,
        invalidos: Invalidos,
        lote: usize,
    ) -> Self {
        let todos = t.esquema().campos();
        let columnas: Vec<usize> = match columnas {
            None => (0..todos.len()).collect(),
            Some(c) => c.iter().copied().filter(|&i| i < todos.len()).collect(),
        };
        let campos: Vec<Campo> = columnas.iter().map(|&i| todos[i].clone()).collect();
        let mut fields = vec![
            Field::new("_recno", DataType::UInt32, false),
            Field::new("_deleted", DataType::Boolean, false),
        ];
        for c in &campos {
            fields.push(Field::new(&c.nombre, tipo_arrow(c, numericos), true));
        }
        Self {
            columnas,
            campos,
            invalidos,
            tamano_lote: lote.max(1),
            esquema: Arc::new(Schema::new(fields)),
        }
    }

    pub fn esquema(&self) -> SchemaRef {
        Arc::clone(&self.esquema)
    }

    /// Convierte registros decodificados en un `RecordBatch`.
    pub fn lote(&self, registros: &[Registro]) -> Result<RecordBatch, ArrowError> {
        let n = registros.len();
        let mut recno = UInt32Builder::with_capacity(n);
        let mut borrado = BooleanBuilder::with_capacity(n);
        let mut columnas: Vec<Columna> = self.esquema.fields()[2..]
            .iter()
            .map(|f| Columna::nueva(f.data_type(), n))
            .collect::<Result<_, _>>()?;
        for r in registros {
            recno.append_value(r.numero);
            borrado.append_value(r.borrado);
            for ((col, &i), campo) in columnas.iter_mut().zip(&self.columnas).zip(&self.campos) {
                let valor = r.valores.get(i).unwrap_or(&Valor::Nulo);
                if let Err(motivo) = col.agregar(valor) {
                    if self.invalidos == Invalidos::Error {
                        return Err(ArrowError::InvalidArgumentError(format!(
                            "registro {}, campo {}: {motivo}",
                            r.numero, campo.nombre
                        )));
                    }
                    col.nulo();
                }
            }
        }
        let mut arrays: Vec<ArrayRef> = vec![Arc::new(recno.finish()), Arc::new(borrado.finish())];
        arrays.extend(columnas.into_iter().map(Columna::terminar));
        RecordBatch::try_new(Arc::clone(&self.esquema), arrays)
    }
}

/// Precisión y escala de un campo N/F: la longitud incluye el signo y el
/// punto, así que siempre alcanza.
fn precision(c: &Campo) -> (u8, i8) {
    let escala = c.decimales.min(37);
    let p = (c.longitud as u8).clamp(escala + 1, 38);
    (p, escala as i8)
}

/// Tipo Arrow de un campo.
pub fn tipo_arrow(c: &Campo, numericos: Numericos) -> DataType {
    let binario = c.es_binario();
    match c.tipo {
        TipoCampo::Caracter | TipoCampo::Varchar if !binario => DataType::Utf8,
        TipoCampo::Caracter | TipoCampo::Varchar | TipoCampo::Varbinary => DataType::Binary,
        TipoCampo::Numerico | TipoCampo::Flotante => match numericos {
            Numericos::Decimal => {
                let (p, s) = precision(c);
                DataType::Decimal128(p, s)
            }
            Numericos::Float => DataType::Float64,
        },
        TipoCampo::Moneda => match numericos {
            Numericos::Decimal => DataType::Decimal128(19, 4),
            Numericos::Float => DataType::Float64,
        },
        TipoCampo::Entero => DataType::Int32,
        TipoCampo::Doble => DataType::Float64,
        TipoCampo::Fecha => DataType::Date32,
        TipoCampo::FechaHora => DataType::Timestamp(TimeUnit::Millisecond, None),
        TipoCampo::Logico => DataType::Boolean,
        TipoCampo::Memo if !binario => DataType::LargeUtf8,
        TipoCampo::Memo | TipoCampo::General | TipoCampo::Blob => DataType::LargeBinary,
        TipoCampo::NullFlags | TipoCampo::Desconocido(_) => DataType::Binary,
    }
}

enum Columna {
    Texto(StringBuilder),
    TextoLargo(LargeStringBuilder),
    Binario(BinaryBuilder),
    BinarioLargo(LargeBinaryBuilder),
    Decimal(Decimal128Builder, u32),
    Doble(Float64Builder),
    Entero(Int32Builder),
    Fecha(Date32Builder),
    FechaHora(TimestampMillisecondBuilder),
    Logico(BooleanBuilder),
}

const EPOCA: NaiveDate = match NaiveDate::from_ymd_opt(1970, 1, 1) {
    Some(f) => f,
    None => panic!("fecha de época"),
};

impl Columna {
    fn nueva(tipo: &DataType, capacidad: usize) -> Result<Self, ArrowError> {
        Ok(match tipo {
            DataType::Utf8 => {
                Columna::Texto(StringBuilder::with_capacity(capacidad, capacidad * 8))
            }
            DataType::LargeUtf8 => Columna::TextoLargo(LargeStringBuilder::new()),
            DataType::Binary => Columna::Binario(BinaryBuilder::new()),
            DataType::LargeBinary => Columna::BinarioLargo(LargeBinaryBuilder::new()),
            DataType::Decimal128(p, s) => Columna::Decimal(
                Decimal128Builder::with_capacity(capacidad).with_precision_and_scale(*p, *s)?,
                *s as u32,
            ),
            DataType::Float64 => Columna::Doble(Float64Builder::with_capacity(capacidad)),
            DataType::Int32 => Columna::Entero(Int32Builder::with_capacity(capacidad)),
            DataType::Date32 => Columna::Fecha(Date32Builder::with_capacity(capacidad)),
            DataType::Timestamp(TimeUnit::Millisecond, None) => {
                Columna::FechaHora(TimestampMillisecondBuilder::with_capacity(capacidad))
            }
            DataType::Boolean => Columna::Logico(BooleanBuilder::with_capacity(capacidad)),
            otro => {
                return Err(ArrowError::NotYetImplemented(format!(
                    "tipo de columna {otro}"
                )))
            }
        })
    }

    fn nulo(&mut self) {
        match self {
            Columna::Texto(b) => b.append_null(),
            Columna::TextoLargo(b) => b.append_null(),
            Columna::Binario(b) => b.append_null(),
            Columna::BinarioLargo(b) => b.append_null(),
            Columna::Decimal(b, _) => b.append_null(),
            Columna::Doble(b) => b.append_null(),
            Columna::Entero(b) => b.append_null(),
            Columna::Fecha(b) => b.append_null(),
            Columna::FechaHora(b) => b.append_null(),
            Columna::Logico(b) => b.append_null(),
        }
    }

    /// Añade un valor; si no se puede representar, devuelve el motivo y no
    /// añade nada.
    fn agregar(&mut self, v: &Valor) -> Result<(), String> {
        if let Valor::Invalido { motivo, .. } = v {
            return Err(motivo.clone());
        }
        if matches!(v, Valor::Nulo | Valor::Vacio) {
            self.nulo();
            return Ok(());
        }
        let numero = |v: &Valor| -> Option<Decimal> {
            match v {
                Valor::Numero(d) | Valor::Moneda(d) => Some(*d),
                Valor::Entero(i) => Some(Decimal::from(*i)),
                Valor::Doble(f) => Decimal::try_from(*f).ok(),
                _ => None,
            }
        };
        match (self, v) {
            (Columna::Texto(b), Valor::Texto(s)) => b.append_value(s),
            (Columna::TextoLargo(b), Valor::Texto(s)) => b.append_value(s),
            (Columna::Binario(b), Valor::Binario(x)) => b.append_value(x),
            (Columna::BinarioLargo(b), Valor::Binario(x)) => b.append_value(x),
            (Columna::Decimal(b, escala), v) => {
                let mut d = numero(v).ok_or("no es un número")?;
                d.rescale(*escala);
                if d.scale() != *escala {
                    return Err(format!("{d} no cabe con {escala} decimales"));
                }
                b.append_value(d.mantissa());
            }
            (Columna::Doble(b), Valor::Doble(f)) => b.append_value(*f),
            (Columna::Doble(b), v) => {
                let d = numero(v).ok_or("no es un número")?;
                b.append_value(d.to_f64().ok_or("número fuera de rango")?);
            }
            (Columna::Entero(b), Valor::Entero(i)) => b.append_value(*i),
            (Columna::Fecha(b), Valor::Fecha(f)) => {
                let dias = (*f - EPOCA).num_days();
                b.append_value(i32::try_from(dias).map_err(|_| "fecha fuera de rango")?);
            }
            (Columna::FechaHora(b), Valor::FechaHora(f)) => {
                b.append_value(f.and_utc().timestamp_millis())
            }
            (Columna::Logico(b), Valor::Logico(x)) => b.append_value(*x),
            (_, otro) => return Err(format!("valor inesperado para la columna: {otro:?}")),
        }
        Ok(())
    }

    fn terminar(self) -> ArrayRef {
        match self {
            Columna::Texto(mut b) => Arc::new(b.finish()),
            Columna::TextoLargo(mut b) => Arc::new(b.finish()),
            Columna::Binario(mut b) => Arc::new(b.finish()),
            Columna::BinarioLargo(mut b) => Arc::new(b.finish()),
            Columna::Decimal(mut b, _) => Arc::new(b.finish()),
            Columna::Doble(mut b) => Arc::new(b.finish()),
            Columna::Entero(mut b) => Arc::new(b.finish()),
            Columna::Fecha(mut b) => Arc::new(b.finish()),
            Columna::FechaHora(mut b) => Arc::new(b.finish()),
            Columna::Logico(mut b) => Arc::new(b.finish()),
        }
    }
}

enum Origen {
    Secuencial {
        siguiente: u32,
        restantes: Option<u64>,
        sin_borrados: bool,
        fin: bool,
    },
    Registros {
        registros: Arc<Vec<Registro>>,
        posicion: usize,
    },
}

/// Lotes de registros, leídos a medida que se piden. Implementa
/// `RecordBatchReader`.
pub struct Lotes {
    tabla: Arc<Tabla>,
    op: OpcionesArrow,
    origen: Origen,
}

impl Iterator for Lotes {
    type Item = Result<RecordBatch, ArrowError>;

    fn next(&mut self) -> Option<Self::Item> {
        let lote = self.op.tamano_lote;
        match &mut self.origen {
            Origen::Secuencial {
                siguiente,
                restantes,
                sin_borrados,
                fin,
            } => {
                if *fin || *restantes == Some(0) {
                    return None;
                }
                let cuantos = restantes.map_or(lote, |r| (r as usize).min(lote));
                let mut recorrido = self.tabla.recorrer().desde(*siguiente);
                if *sin_borrados {
                    recorrido = recorrido.sin_borrados();
                }
                let registros = match recorrido.take(cuantos).collect::<Result<Vec<_>, _>>() {
                    Ok(r) => r,
                    Err(e) => {
                        *fin = true;
                        return Some(Err(ArrowError::ExternalError(Box::new(e))));
                    }
                };
                if registros.len() < cuantos {
                    *fin = true;
                }
                if let Some(n) = restantes.as_mut() {
                    *n -= registros.len() as u64;
                }
                let ultimo = registros.last()?;
                *siguiente = ultimo.numero.saturating_add(1);
                Some(self.op.lote(&registros))
            }
            Origen::Registros {
                registros,
                posicion,
            } => {
                if *posicion >= registros.len() {
                    return None;
                }
                let fin = (*posicion + lote).min(registros.len());
                let r = self.op.lote(&registros[*posicion..fin]);
                *posicion = fin;
                Some(r)
            }
        }
    }
}

impl RecordBatchReader for Lotes {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.op.esquema)
    }
}

impl Lotes {
    /// Recorrido en orden físico desde el registro `desde`, con un máximo
    /// de `limite` registros.
    pub fn secuencial(
        tabla: Arc<Tabla>,
        op: OpcionesArrow,
        desde: u32,
        limite: Option<u64>,
        sin_borrados: bool,
    ) -> Self {
        Self {
            tabla,
            op,
            origen: Origen::Secuencial {
                siguiente: desde.max(1),
                restantes: limite,
                sin_borrados,
                fin: false,
            },
        }
    }

    /// Registros ya leídos (por ejemplo, el resultado de una búsqueda).
    pub fn de_registros(
        tabla: Arc<Tabla>,
        op: OpcionesArrow,
        registros: Arc<Vec<Registro>>,
    ) -> Self {
        Self {
            tabla,
            op,
            origen: Origen::Registros {
                registros,
                posicion: 0,
            },
        }
    }
}
