//! Escritura por SQL: `INSERT`, `UPDATE` y `DELETE` sobre una tabla de una
//! fuente de pruebas, para clientes con la fuente en su lista `escribir`.
//!
//! Cada sentencia se convierte en un `SELECT` que DataFusion resuelve (con el
//! índice o por `_recno` si se puede): las filas que cambian y sus valores
//! nuevos, o las filas que se añaden. Después se aplican una a una con el
//! mismo `Escritor` que la API HTTP, con los bloqueos de VFP 9 y la
//! auditoría.
//!
//! Un DBF no tiene transacciones: primero se simulan todas las filas (si una
//! no se puede escribir, no se escribe ninguna) y después se escriben. Si
//! una escritura falla a mitad, el error dice cuáles quedaron escritas.
//! Dentro de `BEGIN` las escrituras se aplican al momento; un `ROLLBACK`
//! que tendría que deshacerlas da error en lugar de fingir que lo hizo.

use std::sync::Arc;

use async_trait::async_trait;
use datafusion::arrow::array::RecordBatch;
use datafusion::common::{DFSchema, ParamValues, ScalarValue, TableReference};
use datafusion::logical_expr::{EmptyRelation, LogicalPlan, LogicalPlanBuilder};
use datafusion::prelude::SessionContext;
use datafusion::sql::parser::Statement as DfStatement;
use datafusion::sql::sqlparser::ast::{
    AssignmentTarget, FromTable, ObjectName, SelectItem, Statement, TableFactor, TableObject,
    TableWithJoins,
};
use datafusion_postgres::arrow_pg::datatypes::df::encode_dataframe;
use datafusion_postgres::hooks::HookClient;
use datafusion_postgres::pgwire::api::portal::Format;
use datafusion_postgres::pgwire::api::results::{Response, Tag};
use datafusion_postgres::pgwire::api::ClientInfo;
use datafusion_postgres::pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use datafusion_postgres::pgwire::messages::response::TransactionStatus;
use datafusion_postgres::pgwire::types::format::FormatOptions;
use datafusion_postgres::QueryHook;
use madriguera::{Ejecucion, Escritor, TratoNulo, Valor};
use serde_json::Value;

use super::proveedor::TablaSql;
use crate::bitacora;
use crate::config::Cliente;
use crate::error::ErrorApi;
use crate::estado::Estado;

/// Metadatos de la conexión: filas escritas desde `BEGIN`.
const ESCRITAS: &str = "madriguera_escritas";
/// Prefijo de metadatos: filas escritas al crear cada punto de guardado.
const PUNTO: &str = "madriguera_punto:";
/// Metadatos de la conexión: formato de resultado del portal que se ejecuta
/// (los ganchos no lo reciben). Lo deja `Consultas::do_query`.
pub(super) const FORMATO: &str = "madriguera_formato";

fn error(codigo: &str, mensaje: impl Into<String>) -> PgWireError {
    PgWireError::UserError(Box::new(ErrorInfo::new(
        "ERROR".into(),
        codigo.into(),
        mensaje.into(),
    )))
}

fn df(e: datafusion::error::DataFusionError) -> PgWireError {
    PgWireError::ApiError(Box::new(e))
}

/// SQLSTATE para un error de la API.
fn de_api(e: ErrorApi) -> PgWireError {
    let codigo = match e.codigo {
        "valor_no_valido" => "22023",
        "busqueda_invalida" => "42703",
        "escritura_no_permitida" => "0A000",
        "bloqueado" | "ocupado" | "archivo_cambio" => "55P03",
        "registro_cambio" => "40001",
        "no_encontrado" | "fuente_inexistente" => "42P01",
        "sin_permiso" | "sin_permiso_escritura" => "42501",
        _ => "XX000",
    };
    error(codigo, e.mensaje)
}

/// `Format` ↔ texto, para pasarlo por los metadatos de la conexión.
pub(super) fn formato_a_texto(f: &Format) -> String {
    match f {
        Format::UnifiedText => "t".into(),
        Format::UnifiedBinary => "b".into(),
        Format::Individual(v) => v
            .iter()
            .map(|x| x.to_string())
            .collect::<Vec<_>>()
            .join(","),
    }
}

fn formato_de_texto(t: Option<&String>) -> Format {
    match t.map(String::as_str) {
        None | Some("t") => Format::UnifiedText,
        Some("b") => Format::UnifiedBinary,
        Some(v) => Format::Individual(v.split(',').filter_map(|x| x.parse().ok()).collect()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Clase {
    Alta,
    Cambio,
    Baja,
}

impl Clase {
    fn etiqueta(self) -> &'static str {
        match self {
            Clase::Alta => "INSERT",
            Clase::Cambio => "UPDATE",
            Clase::Baja => "DELETE",
        }
    }
}

/// Una sentencia de escritura ya entendida.
struct Preparada {
    clase: Clase,
    tabla: TablaSql,
    /// La tabla tal como se escribió (con alias), para el `FROM`.
    relacion: String,
    /// Consulta que da las filas. En un cambio: `_recno` y los valores
    /// nuevos; en una baja: `_recno` y lo que pide `RETURNING`; en un alta:
    /// los valores de cada fila. `None`: `INSERT … DEFAULT VALUES`.
    consulta: Option<String>,
    /// Campos que se escriben, en el orden de las columnas de la consulta.
    campos: Vec<String>,
    returning: Option<Vec<SelectItem>>,
}

fn rechazar(que: &str) -> PgWireError {
    error(
        "0A000",
        format!("{que} no se admite al escribir en madriguera"),
    )
}

/// Último identificador de un nombre (`t.col` → `col`), sin comillas.
fn ultimo(n: &ObjectName) -> String {
    n.0.last()
        .and_then(|p| p.as_ident())
        .map(|i| i.value.clone())
        .unwrap_or_else(|| n.to_string())
}

fn sola_tabla(t: &TableWithJoins) -> PgWireResult<&ObjectName> {
    if !t.joins.is_empty() {
        return Err(rechazar("escribir con JOIN"));
    }
    match &t.relation {
        TableFactor::Table { name, .. } => Ok(name),
        _ => Err(rechazar("escribir en algo que no es una tabla")),
    }
}

fn lista(items: &[SelectItem]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn donde(sel: &Option<datafusion::sql::sqlparser::ast::Expr>) -> String {
    sel.as_ref()
        .map(|e| format!(" WHERE {e}"))
        .unwrap_or_default()
}

/// Es una sentencia de escritura que se trata aquí.
fn es_escritura(s: &Statement) -> bool {
    matches!(
        s,
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)
    )
}

pub(super) struct Escritura {
    estado: Arc<Estado>,
    cliente: Arc<Cliente>,
}

impl Escritura {
    pub(super) fn nueva(estado: Arc<Estado>, cliente: Arc<Cliente>) -> Self {
        Self { estado, cliente }
    }

    async fn tabla(&self, ctx: &SessionContext, nombre: &ObjectName) -> PgWireResult<TablaSql> {
        let referencia = TableReference::parse_str(&nombre.to_string());
        let proveedor = ctx
            .table_provider(referencia)
            .await
            .map_err(|_| error("42P01", format!("no existe la tabla {nombre}")))?;
        let t = proveedor
            .downcast_ref::<TablaSql>()
            .ok_or_else(|| error("42809", format!("{nombre} no es una tabla de una fuente")))?
            .clone();
        if !self.cliente.puede_escribir(t.fuente()) {
            return Err(error(
                "42501",
                format!(
                    "el cliente {} no puede escribir en la fuente {}",
                    self.cliente.nombre,
                    t.fuente()
                ),
            ));
        }
        Ok(t)
    }

    /// Campo de la tabla para una columna que se escribe.
    fn campo(t: &TablaSql, columna: &str) -> PgWireResult<String> {
        if columna.eq_ignore_ascii_case("_recno") {
            return Err(error("428C9", "_recno no se puede escribir"));
        }
        t.campo(columna)
            .map(str::to_string)
            .ok_or_else(|| error("42703", format!("no existe la columna {columna}")))
    }

    async fn preparar(&self, s: &Statement, ctx: &SessionContext) -> PgWireResult<Preparada> {
        match s {
            Statement::Update(u) => {
                if u.from.is_some() {
                    return Err(rechazar("UPDATE … FROM"));
                }
                if !u.order_by.is_empty() || u.limit.is_some() || u.or.is_some() {
                    return Err(rechazar("UPDATE con ORDER BY, LIMIT u OR"));
                }
                if u.output.is_some() {
                    return Err(rechazar("OUTPUT"));
                }
                let tabla = self.tabla(ctx, sola_tabla(&u.table)?).await?;
                let mut campos = Vec::new();
                let mut columnas = vec!["_recno".to_string()];
                for (i, a) in u.assignments.iter().enumerate() {
                    let AssignmentTarget::ColumnName(n) = &a.target else {
                        return Err(rechazar("asignar varias columnas a la vez"));
                    };
                    let campo = Self::campo(&tabla, &ultimo(n))?;
                    if campos.contains(&campo) {
                        return Err(error(
                            "42601",
                            format!("la columna {} se asigna dos veces", campo.to_lowercase()),
                        ));
                    }
                    campos.push(campo);
                    columnas.push(format!("({}) AS \"_v{i}\"", a.value));
                }
                let relacion = u.table.relation.to_string();
                Ok(Preparada {
                    clase: Clase::Cambio,
                    consulta: Some(format!(
                        "SELECT {} FROM {relacion}{}",
                        columnas.join(", "),
                        donde(&u.selection)
                    )),
                    tabla,
                    relacion,
                    campos,
                    returning: u.returning.clone(),
                })
            }
            Statement::Delete(d) => {
                if d.using.is_some() {
                    return Err(rechazar("DELETE … USING"));
                }
                if !d.tables.is_empty() || !d.order_by.is_empty() || d.limit.is_some() {
                    return Err(rechazar("DELETE de varias tablas, con ORDER BY o LIMIT"));
                }
                if d.output.is_some() {
                    return Err(rechazar("OUTPUT"));
                }
                let (FromTable::WithFromKeyword(desde) | FromTable::WithoutKeyword(desde)) =
                    &d.from;
                let [t] = desde.as_slice() else {
                    return Err(rechazar("DELETE de varias tablas"));
                };
                let tabla = self.tabla(ctx, sola_tabla(t)?).await?;
                let relacion = t.relation.to_string();
                let extra = d
                    .returning
                    .as_ref()
                    .map(|r| format!(", {}", lista(r)))
                    .unwrap_or_default();
                Ok(Preparada {
                    clase: Clase::Baja,
                    consulta: Some(format!(
                        "SELECT _recno{extra} FROM {relacion}{}",
                        donde(&d.selection)
                    )),
                    tabla,
                    relacion,
                    campos: Vec::new(),
                    returning: d.returning.clone(),
                })
            }
            Statement::Insert(i) => {
                if i.on.is_some() || i.or.is_some() || i.ignore {
                    return Err(rechazar("INSERT … ON CONFLICT"));
                }
                if i.overwrite || i.partitioned.is_some() || !i.after_columns.is_empty() {
                    return Err(rechazar("INSERT OVERWRITE o con particiones"));
                }
                if !i.assignments.is_empty() {
                    return Err(rechazar("INSERT … SET"));
                }
                if i.output.is_some() {
                    return Err(rechazar("OUTPUT"));
                }
                let TableObject::TableName(nombre) = &i.table else {
                    return Err(rechazar("INSERT en una función de tabla"));
                };
                let tabla = self.tabla(ctx, nombre).await?;
                let campos = if i.columns.is_empty() {
                    match &i.source {
                        // DEFAULT VALUES: todo en blanco.
                        None => Vec::new(),
                        Some(_) => tabla.campos().to_vec(),
                    }
                } else {
                    let mut c = Vec::new();
                    for col in &i.columns {
                        let campo = Self::campo(&tabla, &ultimo(col))?;
                        if c.contains(&campo) {
                            return Err(error(
                                "42701",
                                format!("la columna {} está dos veces", campo.to_lowercase()),
                            ));
                        }
                        c.push(campo);
                    }
                    c
                };
                Ok(Preparada {
                    clase: Clase::Alta,
                    consulta: i.source.as_ref().map(|q| q.to_string()),
                    relacion: match &i.table_alias {
                        Some(a) => format!("{nombre} AS {}", a.alias),
                        None => nombre.to_string(),
                    },
                    tabla,
                    campos,
                    returning: i.returning.clone(),
                })
            }
            _ => Err(error("XX000", "no es una sentencia de escritura")),
        }
    }

    /// Plan que describe la sentencia preparada: tipos de los parámetros
    /// (los de DataFusion para la sentencia sin `RETURNING`) y columnas del
    /// resultado (las de `RETURNING`, o ninguna).
    async fn describir(&self, s: &Statement, ctx: &SessionContext) -> PgWireResult<LogicalPlan> {
        let p = self.preparar(s, ctx).await?;
        let mut sin_returning = s.clone();
        match &mut sin_returning {
            Statement::Insert(i) => i.returning = None,
            Statement::Update(u) => u.returning = None,
            Statement::Delete(d) => d.returning = None,
            _ => {}
        }
        let estado = ctx.state();
        // Con los tipos de las columnas destino; si DataFusion no sabe
        // planificarla, al menos los de la consulta que da las filas.
        let dml = match estado
            .statement_to_plan(DfStatement::Statement(Box::new(sin_returning)))
            .await
        {
            Ok(plan) => plan,
            Err(_) => match &p.consulta {
                Some(c) => estado.create_logical_plan(c).await.map_err(df)?,
                None => vacio(),
            },
        };
        let Some(r) = &p.returning else {
            return Ok(dml);
        };
        let devuelve = estado
            .create_logical_plan(&format!("SELECT {} FROM {}", lista(r), p.relacion))
            .await
            .map_err(df)?;
        // Nunca se ejecuta: solo junta los parámetros de uno y las columnas
        // del otro.
        let columnas: Vec<_> = devuelve
            .schema()
            .columns()
            .into_iter()
            .map(datafusion::prelude::Expr::Column)
            .collect();
        LogicalPlanBuilder::from(devuelve)
            .cross_join(dml)
            .and_then(|b| b.project(columnas))
            .and_then(|b| b.build())
            .map_err(df)
    }

    async fn ejecutar(
        &self,
        s: &Statement,
        ctx: &SessionContext,
        params: &ParamValues,
        client: &mut dyn HookClient,
    ) -> PgWireResult<Response> {
        let p = self.preparar(s, ctx).await?;
        let lotes = match &p.consulta {
            Some(c) => filas(ctx, c, params).await?,
            None => Vec::new(),
        };
        let mut filas_leidas: Vec<Vec<ScalarValue>> = Vec::new();
        for l in &lotes {
            for i in 0..l.num_rows() {
                filas_leidas.push(
                    l.columns()
                        .iter()
                        .map(|c| ScalarValue::try_from_array(c, i))
                        .collect::<Result<_, _>>()
                        .map_err(df)?,
                );
            }
        }
        if p.consulta.is_none() {
            filas_leidas.push(Vec::new());
        }
        let maximo = self.estado.servidor.max_registros;
        if filas_leidas.len() > maximo {
            return Err(error(
                "54000",
                format!(
                    "la sentencia escribiría {} filas; el máximo por sentencia es {maximo}",
                    filas_leidas.len()
                ),
            ));
        }
        let ancho = match p.clase {
            Clase::Alta => 0,
            Clase::Cambio | Clase::Baja => 1,
        } + p.campos.len();
        if p.clase == Clase::Alta {
            if let Some(f) = filas_leidas.iter().find(|f| f.len() != ancho) {
                return Err(error(
                    "42601",
                    format!(
                        "INSERT da {} valores por fila para {ancho} columnas",
                        f.len()
                    ),
                ));
            }
        }
        // Lo que devuelve un DELETE … RETURNING se lee antes de borrar.
        let devueltas_baja: Vec<RecordBatch> = if p.clase == Clase::Baja && p.returning.is_some() {
            let n = lotes.first().map(|l| l.num_columns()).unwrap_or(0);
            lotes
                .iter()
                .map(|l| l.project(&(1..n).collect::<Vec<_>>()))
                .collect::<Result<_, _>>()
                .map_err(|e| df(e.into()))?
        } else {
            Vec::new()
        };

        let estado = Arc::clone(&self.estado);
        let cliente = Arc::clone(&self.cliente);
        let (fuente, nombre) = (p.tabla.fuente().to_string(), p.tabla.nombre().to_string());
        let (clase, campos) = (p.clase, p.campos.clone());
        let sql = s.to_string();
        let numeros = self
            .estado
            .bloqueante(move |estado| {
                aplicar(
                    estado,
                    &cliente,
                    &fuente,
                    &nombre,
                    clase,
                    &campos,
                    filas_leidas,
                    &sql,
                )
            })
            .await
            .map_err(de_api)?;
        drop(estado);

        if client.transaction_status() == TransactionStatus::Transaction && !numeros.is_empty() {
            let previas: usize = client
                .metadata()
                .get(ESCRITAS)
                .and_then(|x| x.parse().ok())
                .unwrap_or(0);
            client
                .metadata_mut()
                .insert(ESCRITAS.into(), (previas + numeros.len()).to_string());
        }

        let Some(r) = &p.returning else {
            let tag = Tag::new(p.clase.etiqueta()).with_rows(numeros.len());
            return Ok(Response::Execution(match p.clase {
                Clase::Alta => tag.with_oid(0),
                _ => tag,
            }));
        };
        let datos = if p.clase == Clase::Baja {
            ctx.read_batches(devueltas_baja).map_err(df)?
        } else if numeros.is_empty() {
            ctx.sql(&format!("SELECT {} FROM {} LIMIT 0", lista(r), p.relacion))
                .await
                .map_err(df)?
        } else {
            let lista_n: Vec<String> = numeros.iter().map(u32::to_string).collect();
            let plan = ctx
                .state()
                .create_logical_plan(&format!(
                    "SELECT {} FROM {} WHERE _recno IN ({}) ORDER BY _recno",
                    lista(r),
                    p.relacion,
                    lista_n.join(", ")
                ))
                .await
                .map_err(df)?
                .with_param_values(params.clone())
                .map_err(df)?;
            ctx.execute_logical_plan(plan).await.map_err(df)?
        };
        let formato = formato_de_texto(client.metadata().get(FORMATO));
        let opciones = Arc::new(FormatOptions::from_client_metadata(client.metadata()));
        let respuesta = encode_dataframe(datos, &formato, Some(opciones)).await?;
        Ok(Response::Query(respuesta))
    }

    /// `BEGIN`, `COMMIT`, `SAVEPOINT` y `ROLLBACK`: lleva la cuenta de lo
    /// escrito y rechaza deshacerlo. `None`: que siga el gancho siguiente.
    fn transaccion(s: &Statement, client: &mut dyn HookClient) -> Option<PgWireResult<Response>> {
        let escritas = |c: &dyn HookClient, clave: &str| -> usize {
            c.metadata()
                .get(clave)
                .and_then(|x| x.parse().ok())
                .unwrap_or(0)
        };
        let limpiar = |c: &mut dyn HookClient| {
            c.metadata_mut()
                .retain(|k, _| k != ESCRITAS && !k.starts_with(PUNTO));
        };
        match s {
            Statement::StartTransaction { .. } => {
                if client.transaction_status() == TransactionStatus::Idle {
                    limpiar(client);
                }
                None
            }
            Statement::Commit { .. } => {
                limpiar(client);
                None
            }
            Statement::Savepoint { name } => {
                let n = escritas(client, ESCRITAS);
                client
                    .metadata_mut()
                    .insert(format!("{PUNTO}{}", name.value), n.to_string());
                None
            }
            Statement::Rollback { savepoint, .. } => {
                let total = escritas(client, ESCRITAS);
                let desde = match savepoint {
                    Some(p) => escritas(client, &format!("{PUNTO}{}", p.value)),
                    None => 0,
                };
                if total > desde {
                    // La transacción queda abortada: el ROLLBACK siguiente
                    // la cierra.
                    limpiar(client);
                    bitacora::escribir(format_args!(
                        "{} sql: ROLLBACK rechazado ({} filas ya escritas)",
                        client
                            .metadata()
                            .get("madriguera_cliente")
                            .cloned()
                            .unwrap_or_default(),
                        total - desde
                    ));
                    return Some(Err(error(
                        "25P02",
                        format!(
                            "no se puede deshacer: {} filas ya están escritas en las tablas \
                             (un DBF no tiene transacciones). La transacción queda abortada; \
                             otro ROLLBACK la cierra",
                            total - desde
                        ),
                    )));
                }
                // Volver a un punto de guardado no termina la transacción
                // (el gancho de transacciones la daría por cerrada).
                savepoint
                    .is_some()
                    .then(|| Ok(Response::Execution(Tag::new("ROLLBACK"))))
            }
            _ => None,
        }
    }
}

fn vacio() -> LogicalPlan {
    LogicalPlan::EmptyRelation(EmptyRelation {
        produce_one_row: false,
        schema: Arc::new(DFSchema::empty()),
    })
}

/// Ejecuta una consulta con los parámetros de la sentencia.
async fn filas(
    ctx: &SessionContext,
    consulta: &str,
    params: &ParamValues,
) -> PgWireResult<Vec<RecordBatch>> {
    let plan = ctx
        .state()
        .create_logical_plan(consulta)
        .await
        .map_err(df)?
        .with_param_values(params.clone())
        .map_err(df)?;
    ctx.execute_logical_plan(plan)
        .await
        .map_err(df)?
        .collect()
        .await
        .map_err(df)
}

/// Valor de DataFusion → `Valor`, antes de adaptarlo al tipo del campo.
fn valor_arrow(campo: &str, v: &ScalarValue) -> Result<Valor, ErrorApi> {
    use ScalarValue as S;
    if v.is_null() {
        return Ok(Valor::Nulo);
    }
    let no_valido = |motivo: String| {
        ErrorApi::from(madriguera::Error::ValorNoValido {
            campo: campo.to_string(),
            motivo,
        })
    };
    Ok(match v {
        S::Utf8(Some(s)) | S::LargeUtf8(Some(s)) | S::Utf8View(Some(s)) => Valor::Texto(s.clone()),
        S::Boolean(Some(b)) => Valor::Logico(*b),
        S::Int8(Some(n)) => Valor::Entero((*n).into()),
        S::Int16(Some(n)) => Valor::Entero((*n).into()),
        S::Int32(Some(n)) => Valor::Entero(*n),
        S::UInt8(Some(n)) => Valor::Entero((*n).into()),
        S::UInt16(Some(n)) => Valor::Entero((*n).into()),
        S::Int64(_) | S::UInt32(_) | S::UInt64(_) | S::Decimal128(..) => Valor::Numero(
            v.to_string()
                .parse()
                .map_err(|_| no_valido(format!("{v} no cabe en un decimal")))?,
        ),
        S::Float32(Some(x)) => Valor::Doble((*x).into()),
        S::Float64(Some(x)) => Valor::Doble(*x),
        S::Date32(Some(d)) => Valor::Fecha(
            chrono::NaiveDate::from_num_days_from_ce_opt(d + 719_163)
                .ok_or_else(|| no_valido(format!("fecha fuera de rango ({d})")))?,
        ),
        S::TimestampSecond(Some(_), _)
        | S::TimestampMillisecond(Some(_), _)
        | S::TimestampMicrosecond(Some(_), _)
        | S::TimestampNanosecond(Some(_), _) => {
            let micros = match v.cast_to(&datafusion::arrow::datatypes::DataType::Timestamp(
                datafusion::arrow::datatypes::TimeUnit::Microsecond,
                None,
            )) {
                Ok(S::TimestampMicrosecond(Some(m), _)) => m,
                _ => return Err(no_valido(format!("{v} no es una fecha y hora válida"))),
            };
            Valor::FechaHora(
                chrono::DateTime::from_timestamp_micros(micros)
                    .ok_or_else(|| no_valido(format!("{v} fuera de rango")))?
                    .naive_utc(),
            )
        }
        S::Binary(Some(b)) | S::LargeBinary(Some(b)) | S::BinaryView(Some(b)) => {
            Valor::Binario(b.clone())
        }
        otro => {
            return Err(no_valido(format!(
                "{otro} ({}) no se puede escribir",
                otro.data_type()
            )))
        }
    })
}

fn como_ref(p: &[(String, Valor)]) -> Vec<(&str, Valor)> {
    p.iter().map(|(c, v)| (c.as_str(), v.clone())).collect()
}

/// Simula todas las filas y, si todas se pueden escribir, las escribe.
/// Devuelve los números de registro afectados.
#[allow(clippy::too_many_arguments)]
fn aplicar(
    estado: &Estado,
    cliente: &Cliente,
    fuente: &str,
    nombre: &str,
    clase: Clase,
    campos: &[String],
    filas: Vec<Vec<ScalarValue>>,
    sql: &str,
) -> Result<Vec<u32>, ErrorApi> {
    if filas.is_empty() {
        return Ok(Vec::new());
    }
    let auditoria = estado
        .auditoria
        .as_ref()
        .ok_or_else(|| ErrorApi::interno("escritura sin auditoría configurada"))?;
    let mut e: Escritor = estado.fuentes.fuente(fuente)?.abrir_escritura(nombre)?;
    e.identificar_cliente(cliente.nombre.clone());
    let calificado = format!("{fuente}.{nombre}");
    // (número de registro, valores adaptados)
    let mut preparadas: Vec<(u32, Vec<(String, Valor)>)> = Vec::with_capacity(filas.len());
    let en_fila = |i: usize, mut a: ErrorApi| {
        a.mensaje = format!("fila {}: {}; no se escribió ninguna", i + 1, a.mensaje);
        a
    };
    for (i, f) in filas.iter().enumerate() {
        let (numero, valores) = match clase {
            Clase::Alta => (0, &f[..]),
            Clase::Cambio | Clase::Baja => {
                let n = match &f[0] {
                    ScalarValue::UInt32(Some(n)) => *n,
                    otro => return Err(ErrorApi::interno(format!("_recno inesperado: {otro}"))),
                };
                (n, &f[1..])
            }
        };
        let valores = match clase {
            Clase::Baja => Vec::new(),
            _ => campos
                .iter()
                .zip(valores)
                .map(|(c, v)| {
                    let x = e.adaptar(c, valor_arrow(c, v)?, TratoNulo::OBlanco)?;
                    Ok((c.clone(), x))
                })
                .collect::<Result<_, ErrorApi>>()
                .map_err(|a| en_fila(i, a))?,
        };
        preparadas.push((numero, valores));
    }

    let uno = |e: &mut Escritor,
               numero: u32,
               p: &[(String, Valor)],
               ej: Ejecucion|
     -> Result<(u32, Option<Value>), madriguera::Error> {
        {
            Ok(match clase {
                Clase::Alta => {
                    let a = e.agregar(&como_ref(p), ej)?;
                    (a.numero, a.escrito.then(|| a.informe(&calificado, true)))
                }
                Clase::Cambio => {
                    let c = e.cambiar(numero, &como_ref(p), None, ej)?;
                    (
                        numero,
                        c.escrito.then(|| c.informe(&calificado, "cambiar", true)),
                    )
                }
                Clase::Baja => {
                    let c = e.borrar(numero, None, ej)?;
                    (
                        numero,
                        c.escrito.then(|| c.informe(&calificado, "borrar", true)),
                    )
                }
            })
        }
    };
    // Primero todas simuladas: si una no se puede, no se escribe ninguna.
    for (i, (numero, p)) in preparadas.iter().enumerate() {
        uno(&mut e, *numero, p, Ejecucion::Simular).map_err(|err| en_fila(i, err.into()))?;
    }
    let mut hechos = Vec::with_capacity(preparadas.len());
    for (numero, p) in &preparadas {
        let parcial = |a: ErrorApi, hechos: &[u32]| {
            let mut a = a;
            if !hechos.is_empty() {
                a.mensaje = format!(
                    "{}; ya quedaron escritos los registros {:?} (un DBF no tiene transacciones)",
                    a.mensaje, hechos
                );
            }
            a
        };
        let (n, informe) = uno(&mut e, *numero, p, Ejecucion::Aplicar)
            .map_err(|err| parcial(err.into(), &hechos))?;
        if let Some(mut informe) = informe {
            informe["sql"] = Value::String(sql.to_string());
            auditoria
                .anotar(&informe, Some(&cliente.nombre))
                .map_err(|err| parcial(err.into(), &hechos))?;
        }
        hechos.push(n);
    }
    bitacora::escribir(format_args!(
        "{} sql: {} {} filas en {calificado}",
        cliente.nombre,
        clase.etiqueta(),
        hechos.len()
    ));
    Ok(hechos)
}

#[async_trait]
impl QueryHook for Escritura {
    async fn handle_simple_query(
        &self,
        statement: &Statement,
        ctx: &SessionContext,
        client: &mut dyn HookClient,
    ) -> Option<PgWireResult<Response>> {
        if es_escritura(statement) {
            client.metadata_mut().remove(FORMATO);
            return Some(
                self.ejecutar(statement, ctx, &ParamValues::List(Vec::new()), client)
                    .await,
            );
        }
        Self::transaccion(statement, client)
    }

    async fn handle_extended_parse_query(
        &self,
        statement: &Statement,
        ctx: &SessionContext,
        _client: &(dyn ClientInfo + Send + Sync),
    ) -> Option<PgWireResult<LogicalPlan>> {
        if es_escritura(statement) {
            return Some(self.describir(statement, ctx).await);
        }
        None
    }

    async fn handle_extended_query(
        &self,
        statement: &Statement,
        _plan: &LogicalPlan,
        params: &ParamValues,
        ctx: &SessionContext,
        client: &mut dyn HookClient,
    ) -> Option<PgWireResult<Response>> {
        if es_escritura(statement) {
            return Some(self.ejecutar(statement, ctx, params, client).await);
        }
        Self::transaccion(statement, client)
    }
}
