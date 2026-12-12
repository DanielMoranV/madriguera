//! Tablas de las fuentes como tablas de DataFusion.
//!
//! Cada fuente es un esquema y cada `.dbf` una tabla, con nombres de tabla
//! y de columna en minúsculas (como los identificadores sin comillas de
//! PostgreSQL). Se añade la columna `_recno`; los registros borrados no se
//! devuelven y los campos ocultos al cliente no existen.
//!
//! Los filtros `=`, `IN`, `<`, `<=`, `>`, `>=`, `BETWEEN` y `LIKE 'abc%'`
//! sobre un campo con un tag utilizable se resuelven por el índice, y
//! `_recno = n` o `_recno IN (…)` leen solo esos registros. Se
//! declaran inexactos: DataFusion los vuelve a aplicar sobre lo leído, así
//! que el resultado es el mismo con o sin índice.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::RecordBatch;
use datafusion::arrow::datatypes::{Field, Schema, SchemaRef};
use datafusion::catalog::SchemaProvider;
use datafusion::catalog::{Session, TableProvider};
use datafusion::common::{DataFusionError, Result as DfResult, ScalarValue};
use datafusion::datasource::TableType;
use datafusion::execution::{SendableRecordBatchStream, TaskContext};
use datafusion::logical_expr::expr::InList;
use datafusion::logical_expr::{
    Between, BinaryExpr, Expr, Like, Operator, TableProviderFilterPushDown,
};
use datafusion::physical_plan::stream::RecordBatchReceiverStream;
use datafusion::physical_plan::streaming::{PartitionStream, StreamingTableExec};
use datafusion::physical_plan::ExecutionPlan;
use madriguera::arrow::{Invalidos, Lotes, Numericos, OpcionesArrow};
use madriguera::expr::Tipo;
use madriguera::indice::valor_desde_texto;
use madriguera::{Criterio, ModoBusqueda, Sobre, Tabla, Valor};

use crate::config::Cliente;
use crate::estado::Estado;
use crate::vista::Vista;

const LOTE: usize = 8192;

fn externo<E: std::error::Error + Send + Sync + 'static>(e: E) -> DataFusionError {
    DataFusionError::External(Box::new(e))
}

fn api(e: crate::error::ErrorApi) -> DataFusionError {
    DataFusionError::Execution(e.mensaje)
}

/// Una fuente como esquema.
pub struct EsquemaFuente {
    estado: Arc<Estado>,
    cliente: Arc<Cliente>,
    fuente: String,
}

impl fmt::Debug for EsquemaFuente {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EsquemaFuente({})", self.fuente)
    }
}

impl EsquemaFuente {
    pub fn new(estado: Arc<Estado>, cliente: Arc<Cliente>, fuente: String) -> Self {
        Self {
            estado,
            cliente,
            fuente,
        }
    }
}

#[async_trait]
impl SchemaProvider for EsquemaFuente {
    fn table_names(&self) -> Vec<String> {
        self.estado
            .fuentes
            .fuente(&self.fuente)
            .and_then(|f| f.tablas())
            .map(|v| v.into_iter().map(|n| n.to_lowercase()).collect())
            .unwrap_or_default()
    }

    async fn table(&self, nombre: &str) -> DfResult<Option<Arc<dyn TableProvider>>> {
        let estado = Arc::clone(&self.estado);
        let cliente = Arc::clone(&self.cliente);
        let fuente = self.fuente.clone();
        let nombre = nombre.to_string();
        tokio::task::spawn_blocking(move || {
            let t = match estado.tabla(&fuente, &nombre) {
                Ok(t) => t,
                Err(e) if e.estado == axum::http::StatusCode::NOT_FOUND => return Ok(None),
                Err(e) => return Err(api(e)),
            };
            let p = TablaSql::nueva(estado, &cliente, fuente, nombre, &t)?;
            Ok(Some(Arc::new(p) as Arc<dyn TableProvider>))
        })
        .await
        .map_err(externo)?
    }

    fn table_exist(&self, nombre: &str) -> bool {
        self.table_names()
            .iter()
            .any(|n| n == &nombre.to_lowercase())
    }
}

/// Una tabla vista por un cliente.
#[derive(Clone)]
pub struct TablaSql {
    estado: Arc<Estado>,
    fuente: String,
    nombre: String,
    /// Nombres originales de los campos visibles, en orden.
    campos: Vec<String>,
    /// Campos (en minúsculas) con un tag utilizable.
    con_tag: HashSet<String>,
    esquema: SchemaRef,
}

impl fmt::Debug for TablaSql {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TablaSql({}.{})", self.fuente, self.nombre)
    }
}

/// Índices de los campos `nombres` en la tabla tal como está ahora.
fn indices(t: &Tabla, nombres: &[String]) -> DfResult<Vec<usize>> {
    let todos = t.esquema().campos();
    nombres
        .iter()
        .map(|n| {
            todos.iter().position(|c| &c.nombre == n).ok_or_else(|| {
                DataFusionError::Execution(format!(
                    "la estructura de la tabla cambió (falta el campo {n}); repetir la consulta"
                ))
            })
        })
        .collect()
}

/// Esquema de salida: `_recno` y los campos, en minúsculas.
fn esquema_sql(op: &OpcionesArrow) -> SchemaRef {
    let arrow = op.esquema();
    let campos: Vec<Field> = arrow
        .fields()
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 1)
        .map(|(_, f)| f.as_ref().clone().with_name(f.name().to_lowercase()))
        .collect();
    Arc::new(Schema::new(campos))
}

impl TablaSql {
    fn nueva(
        estado: Arc<Estado>,
        cliente: &Cliente,
        fuente: String,
        nombre: String,
        t: &Tabla,
    ) -> DfResult<Self> {
        let v = Vista::nueva(cliente, &fuente, t);
        let visibles = v.visibles();
        let todos = t.esquema().campos();
        let campos: Vec<String> = visibles.iter().map(|&i| todos[i].nombre.clone()).collect();
        let mut con_tag = HashSet::new();
        if let Some(indice) = t.indice_compartido().map_err(externo)? {
            for c in &campos {
                if indice.tag_para_campo(t, c).is_some() {
                    con_tag.insert(c.to_lowercase());
                }
            }
        }
        let op = OpcionesArrow::nuevas(
            t,
            Some(&visibles),
            Numericos::Decimal,
            Invalidos::Nulo,
            LOTE,
        );
        Ok(Self {
            estado,
            fuente,
            nombre,
            campos,
            con_tag,
            esquema: esquema_sql(&op),
        })
    }

    /// Fuente de la tabla.
    pub(crate) fn fuente(&self) -> &str {
        &self.fuente
    }

    /// Campos visibles, con su nombre original, en orden.
    pub(crate) fn campos(&self) -> &[String] {
        &self.campos
    }

    /// Nombre de la tabla en la fuente.
    pub(crate) fn nombre(&self) -> &str {
        &self.nombre
    }

    /// Campo original para un nombre de columna SQL (solo los visibles).
    pub(crate) fn campo(&self, columna: &str) -> Option<&str> {
        self.campos
            .iter()
            .find(|c| c.eq_ignore_ascii_case(columna))
            .map(String::as_str)
    }
}

/// Una condición sobre una columna que el índice puede resolver.
#[derive(Debug, Clone)]
enum Condicion {
    Igual(Vec<ScalarValue>),
    Desde(ScalarValue),
    Hasta(ScalarValue),
    Prefijo(String),
}

fn columna_literal<'a>(a: &'a Expr, b: &'a Expr) -> Option<(&'a str, &'a ScalarValue)> {
    match (a, b) {
        (Expr::Column(c), Expr::Literal(v, _)) => Some((c.name.as_str(), v)),
        _ => None,
    }
}

/// Condiciones de un filtro, si es de una forma que el índice resuelve.
fn analizar(e: &Expr) -> Option<(String, Vec<Condicion>)> {
    match e {
        // `c = a OR c = b` (así reescribe DataFusion un `IN` corto).
        Expr::BinaryExpr(BinaryExpr {
            left,
            op: Operator::Or,
            right,
        }) => {
            let (ca, a) = analizar(left)?;
            let (cb, b) = analizar(right)?;
            if !ca.eq_ignore_ascii_case(&cb) {
                return None;
            }
            let mut valores = Vec::new();
            for c in a.into_iter().chain(b) {
                match c {
                    Condicion::Igual(v) => valores.extend(v),
                    _ => return None,
                }
            }
            Some((ca, vec![Condicion::Igual(valores)]))
        }
        Expr::BinaryExpr(BinaryExpr { left, op, right }) => {
            let (col, v, op) = match columna_literal(left, right) {
                Some((c, v)) => (c, v, *op),
                None => {
                    let (c, v) = columna_literal(right, left)?;
                    (c, v, op.swap()?)
                }
            };
            if v.is_null() {
                return None;
            }
            let cond = match op {
                Operator::Eq => Condicion::Igual(vec![v.clone()]),
                Operator::Gt | Operator::GtEq => Condicion::Desde(v.clone()),
                Operator::Lt | Operator::LtEq => Condicion::Hasta(v.clone()),
                _ => return None,
            };
            Some((col.to_string(), vec![cond]))
        }
        Expr::Between(Between {
            expr,
            negated: false,
            low,
            high,
        }) => match (expr.as_ref(), low.as_ref(), high.as_ref()) {
            (Expr::Column(c), Expr::Literal(a, _), Expr::Literal(b, _))
                if !a.is_null() && !b.is_null() =>
            {
                Some((
                    c.name.clone(),
                    vec![Condicion::Desde(a.clone()), Condicion::Hasta(b.clone())],
                ))
            }
            _ => None,
        },
        Expr::InList(InList {
            expr,
            list,
            negated: false,
        }) => {
            let Expr::Column(c) = expr.as_ref() else {
                return None;
            };
            let valores = list
                .iter()
                .map(|x| match x {
                    Expr::Literal(v, _) if !v.is_null() => Some(v.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some((c.name.clone(), vec![Condicion::Igual(valores)]))
        }
        Expr::Like(Like {
            negated: false,
            expr,
            pattern,
            escape_char: None,
            case_insensitive: false,
        }) => {
            let (Expr::Column(c), Expr::Literal(v, _)) = (expr.as_ref(), pattern.as_ref()) else {
                return None;
            };
            let patron = match v {
                ScalarValue::Utf8(Some(s))
                | ScalarValue::LargeUtf8(Some(s))
                | ScalarValue::Utf8View(Some(s)) => s,
                _ => return None,
            };
            let prefijo = patron.strip_suffix('%')?;
            if prefijo.is_empty() || prefijo.contains(['%', '_', '\\']) {
                return None;
            }
            Some((
                c.name.clone(),
                vec![Condicion::Prefijo(prefijo.to_string())],
            ))
        }
        _ => None,
    }
}

/// Un literal SQL como valor de búsqueda del tipo del campo.
fn valor(tipo: Tipo, v: &ScalarValue) -> Option<Valor> {
    let texto = match v {
        ScalarValue::Utf8(Some(s))
        | ScalarValue::LargeUtf8(Some(s))
        | ScalarValue::Utf8View(Some(s)) => s.clone(),
        ScalarValue::Boolean(Some(b)) => b.to_string(),
        ScalarValue::Int8(Some(_))
        | ScalarValue::Int16(Some(_))
        | ScalarValue::Int32(Some(_))
        | ScalarValue::Int64(Some(_))
        | ScalarValue::UInt8(Some(_))
        | ScalarValue::UInt16(Some(_))
        | ScalarValue::UInt32(Some(_))
        | ScalarValue::UInt64(Some(_))
        | ScalarValue::Float32(Some(_))
        | ScalarValue::Float64(Some(_))
        | ScalarValue::Decimal128(Some(_), _, _)
        | ScalarValue::Date32(Some(_)) => v.to_string(),
        _ => return None,
    };
    valor_desde_texto(tipo, &texto).ok()
}

/// `_recno = n` o `_recno IN (…)`: los números de registro pedidos.
fn recnos(filtros: &[Expr]) -> Option<Vec<u32>> {
    filtros.iter().find_map(|f| match analizar(f)? {
        (col, conds) if col.eq_ignore_ascii_case("_recno") => match conds.as_slice() {
            [Condicion::Igual(vs)] => vs
                .iter()
                .map(|v| match v {
                    ScalarValue::Int64(Some(n)) => u32::try_from(*n).ok(),
                    ScalarValue::Int32(Some(n)) => u32::try_from(*n).ok(),
                    ScalarValue::UInt32(Some(n)) => Some(*n),
                    ScalarValue::UInt64(Some(n)) => u32::try_from(*n).ok(),
                    _ => None,
                })
                // Un número que no cabe no es de ningún registro.
                .map(|n| Some(n.unwrap_or(0)))
                .collect(),
            _ => None,
        },
        _ => None,
    })
}

/// Qué leer: toda la tabla, unos números de registro o lo que devuelve el
/// índice.
#[derive(Debug, Clone)]
enum Plan {
    Todo,
    Recnos(Vec<u32>),
    Indice {
        campo: String,
        criterios: Vec<Criterio>,
    },
}

impl TablaSql {
    /// Elige la columna indexada con las condiciones más selectivas:
    /// igualdades, después rangos, después prefijos.
    fn planificar(&self, t: &Tabla, filtros: &[Expr]) -> Plan {
        if let Some(r) = recnos(filtros) {
            return Plan::Recnos(r);
        }
        let mut por_columna: BTreeMap<String, Vec<Condicion>> = BTreeMap::new();
        for f in filtros {
            if let Some((col, conds)) = analizar(f) {
                if self.con_tag.contains(&col.to_lowercase()) {
                    por_columna
                        .entry(col.to_lowercase())
                        .or_default()
                        .extend(conds);
                }
            }
        }
        let rango = |c: &[Condicion]| {
            c.iter()
                .any(|x| matches!(x, Condicion::Desde(_) | Condicion::Hasta(_)))
        };
        let elegida = por_columna
            .iter()
            .find(|(_, c)| c.iter().any(|x| matches!(x, Condicion::Igual(_))))
            .or_else(|| por_columna.iter().find(|(_, c)| rango(c)))
            .or_else(|| por_columna.iter().next());
        let Some((col, conds)) = elegida else {
            return Plan::Todo;
        };
        let Some(campo) = self.campo(col) else {
            return Plan::Todo;
        };
        let Ok(tipo) = t.tipo_busqueda(Sobre::Campo(campo)) else {
            return Plan::Todo;
        };
        let criterios = if let Some(Condicion::Igual(vs)) =
            conds.iter().find(|x| matches!(x, Condicion::Igual(_)))
        {
            match vs
                .iter()
                .map(|v| valor(tipo, v))
                .collect::<Option<Vec<_>>>()
            {
                Some(mut vs) if vs.len() == 1 => vec![Criterio::Igual(vs.remove(0))],
                // Un IN o varios OR: una sola búsqueda con todas las claves.
                Some(vs) => vec![Criterio::EnLista(vs)],
                None => return Plan::Todo,
            }
        } else if rango(conds) {
            let mut desde = None;
            let mut hasta = None;
            for c in conds {
                match c {
                    Condicion::Desde(v) => desde = valor(tipo, v),
                    Condicion::Hasta(v) => hasta = valor(tipo, v),
                    _ => {}
                }
            }
            if desde.is_none() && hasta.is_none() {
                return Plan::Todo;
            }
            vec![Criterio::Rango { desde, hasta }]
        } else if let Some(Condicion::Prefijo(p)) = conds.first() {
            vec![Criterio::Prefijo(p.clone())]
        } else {
            return Plan::Todo;
        };
        Plan::Indice {
            campo: campo.to_string(),
            criterios,
        }
    }
}

#[async_trait]
impl TableProvider for TablaSql {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.esquema)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    fn supports_filters_pushdown(
        &self,
        filtros: &[&Expr],
    ) -> DfResult<Vec<TableProviderFilterPushDown>> {
        Ok(filtros
            .iter()
            .map(|f| match analizar(f) {
                Some((col, _)) if self.con_tag.contains(&col.to_lowercase()) => {
                    TableProviderFilterPushDown::Inexact
                }
                Some(_) if recnos(&[(*f).clone()]).is_some() => {
                    TableProviderFilterPushDown::Inexact
                }
                _ => TableProviderFilterPushDown::Unsupported,
            })
            .collect())
    }

    async fn scan(
        &self,
        _state: &dyn Session,
        proyeccion: Option<&Vec<usize>>,
        filtros: &[Expr],
        limite: Option<usize>,
    ) -> DfResult<Arc<dyn ExecutionPlan>> {
        let particion = Particion {
            tabla: self.clone(),
            filtros: filtros.to_vec(),
        };
        Ok(Arc::new(StreamingTableExec::try_new(
            Arc::clone(&self.esquema),
            vec![Arc::new(particion)],
            proyeccion,
            Vec::new(),
            false,
            limite,
        )?))
    }
}

#[derive(Debug)]
struct Particion {
    tabla: TablaSql,
    filtros: Vec<Expr>,
}

impl PartitionStream for Particion {
    fn schema(&self) -> &SchemaRef {
        &self.tabla.esquema
    }

    fn execute(&self, _ctx: Arc<TaskContext>) -> SendableRecordBatchStream {
        let mut b = RecordBatchReceiverStream::builder(Arc::clone(&self.tabla.esquema), 4);
        let tx = b.tx();
        let tabla_sql = self.tabla.clone();
        let filtros = self.filtros.clone();
        b.spawn(async move {
            // Cuenta como una consulta más para `max_concurrentes`.
            let permiso = tabla_sql
                .estado
                .semaforo()
                .acquire_owned()
                .await
                .map_err(|_| DataFusionError::Execution("el servidor se está cerrando".into()))?;
            tokio::task::spawn_blocking(move || {
                let _permiso = permiso;
                let esquema = Arc::clone(&tabla_sql.esquema);
                let t = tabla_sql
                    .estado
                    .tabla(&tabla_sql.fuente, &tabla_sql.nombre)
                    .map_err(api)?;
                let visibles = indices(&t, &tabla_sql.campos)?;
                let op = OpcionesArrow::nuevas(
                    &t,
                    Some(&visibles),
                    Numericos::Decimal,
                    Invalidos::Nulo,
                    LOTE,
                );
                if esquema_sql(&op) != esquema {
                    return Err(DataFusionError::Execution(
                        "la estructura de la tabla cambió; repetir la consulta".into(),
                    ));
                }
                let lotes = match tabla_sql.planificar(&t, &filtros) {
                    Plan::Todo => Lotes::secuencial(Arc::clone(&t), op, 1, None, true),
                    Plan::Recnos(mut numeros) => {
                        numeros.retain(|&n| n >= 1 && n <= t.len());
                        numeros.sort_unstable();
                        numeros.dedup();
                        let registros: Vec<_> = t
                            .registros(&numeros)
                            .map_err(externo)?
                            .into_iter()
                            .filter(|r| !r.borrado)
                            .collect();
                        Lotes::de_registros(Arc::clone(&t), op, Arc::new(registros))
                    }
                    Plan::Indice { campo, criterios } => {
                        let mut registros = Vec::new();
                        for c in &criterios {
                            let r = t
                                .buscar(Sobre::Campo(&campo), c, ModoBusqueda::Auto)
                                .map_err(externo)?;
                            registros.extend(r.registros.into_iter().filter(|r| !r.borrado));
                        }
                        registros.sort_by_key(|r| r.numero);
                        registros.dedup_by_key(|r| r.numero);
                        Lotes::de_registros(Arc::clone(&t), op, Arc::new(registros))
                    }
                };
                let columnas: Vec<usize> = (0..esquema.fields().len() + 1)
                    .filter(|&i| i != 1)
                    .collect();
                for lote in lotes {
                    let lote = lote?.project(&columnas)?;
                    let lote = RecordBatch::try_new(Arc::clone(&esquema), lote.columns().to_vec())?;
                    if tx.blocking_send(Ok(lote)).is_err() {
                        // La consulta ya no necesita más (LIMIT, cancelación).
                        break;
                    }
                }
                Ok(())
            })
            .await
            .map_err(externo)?
        });
        b.build()
    }
}
