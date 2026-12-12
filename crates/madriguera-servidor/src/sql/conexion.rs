//! Conexiones PostgreSQL: autenticación con los tokens de los clientes,
//! una sesión de DataFusion por cliente, consultas y, para quien tenga
//! permiso, escritura (`escritura.rs`).

use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use datafusion::arrow::datatypes::DataType;
use datafusion::common::{DFSchema, ParamValues, ScalarValue};
use datafusion::logical_expr::{
    create_udf, ColumnarValue, EmptyRelation, LogicalPlan, ScalarUDF, Volatility,
};
use datafusion::prelude::{SessionConfig, SessionContext};
use datafusion::sql::sqlparser::ast::{SetExpr, Statement};
use datafusion_postgres::datafusion_pg_catalog::pg_catalog::context::EmptyContextProvider;
use datafusion_postgres::datafusion_pg_catalog::setup_pg_catalog;
use datafusion_postgres::hooks::cursor::CursorStatementHook;
use datafusion_postgres::hooks::set_show::SetShowHook;
use datafusion_postgres::hooks::transactions::TransactionStatementHook;
use datafusion_postgres::hooks::HookClient;
use datafusion_postgres::pgwire::api::auth::{
    finish_authentication, protocol_negotiation, save_startup_parameters_to_metadata,
    DefaultServerParameterProvider, StartupHandler,
};
use datafusion_postgres::pgwire::api::portal::Format;
use datafusion_postgres::pgwire::api::portal::Portal;
use datafusion_postgres::pgwire::api::query::{ExtendedQueryHandler, SimpleQueryHandler};
use datafusion_postgres::pgwire::api::results::{FieldInfo, Response, Tag};
use datafusion_postgres::pgwire::api::stmt::QueryParser;
use datafusion_postgres::pgwire::api::store::PortalStore;
use datafusion_postgres::pgwire::api::{
    ClientInfo, ClientPortalStore, PgWireConnectionState, PgWireServerHandlers,
    PidSecretKeyGenerator, RandomPidSecretKeyGenerator, Type, METADATA_USER,
};
use datafusion_postgres::pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use datafusion_postgres::pgwire::messages::startup::Authentication;
use datafusion_postgres::pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage};
use datafusion_postgres::{DfSessionService, Parser, QueryHook};
use futures::{Sink, SinkExt};

use super::escritura::{formato_a_texto, Escritura, FORMATO};
use super::proveedor::EsquemaFuente;
use crate::bitacora;
use crate::config::Cliente;
use crate::estado::Estado;

/// Clave de metadatos con el cliente autenticado.
const CLIENTE: &str = "madriguera_cliente";
/// Catálogo (la «base de datos» de PostgreSQL).
pub const CATALOGO: &str = "madriguera";

fn error_usuario(codigo: &str, mensaje: impl Into<String>) -> PgWireError {
    PgWireError::UserError(Box::new(ErrorInfo::new(
        "ERROR".into(),
        codigo.into(),
        mensaje.into(),
    )))
}

// ------------------------------------------------------------- autenticación

pub struct Inicio {
    estado: Arc<Estado>,
    tls: bool,
}

#[async_trait]
impl StartupHandler for Inicio {
    async fn on_startup<C>(
        &self,
        client: &mut C,
        message: PgWireFrontendMessage,
    ) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        match message {
            PgWireFrontendMessage::Startup(ref startup) => {
                protocol_negotiation(client, startup).await?;
                save_startup_parameters_to_metadata(client, startup);
                // Los parámetros de arranque los elige el cliente: este no.
                client.metadata_mut().remove(CLIENTE);
                if self.tls && !client.is_secure() {
                    return Err(error_usuario(
                        "28000",
                        "el servidor exige SSL (sslmode=require)",
                    ));
                }
                if self.estado.servidor.sin_autenticacion {
                    client.metadata_mut().insert(CLIENTE.into(), "local".into());
                    return self.terminar(client).await;
                }
                client.set_state(PgWireConnectionState::AuthenticationInProgress);
                client
                    .send(PgWireBackendMessage::Authentication(
                        Authentication::CleartextPassword,
                    ))
                    .await?;
            }
            PgWireFrontendMessage::PasswordMessageFamily(pwd) => {
                let pwd = pwd.into_password()?;
                let usuario = client
                    .metadata()
                    .get(METADATA_USER)
                    .cloned()
                    .unwrap_or_default();
                let cliente = self
                    .estado
                    .servidor
                    .autenticar(&pwd.password)
                    .filter(|c| c.nombre == usuario);
                let Some(c) = cliente else {
                    bitacora::escribir(format_args!(
                        "sql: autenticación rechazada para {usuario:?} desde {}",
                        client.socket_addr()
                    ));
                    return Err(PgWireError::InvalidPassword(usuario));
                };
                client
                    .metadata_mut()
                    .insert(CLIENTE.into(), c.nombre.clone());
                self.terminar(client).await?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Inicio {
    async fn terminar<C>(&self, client: &mut C) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let (pid, clave) = RandomPidSecretKeyGenerator::default().generate(client);
        client.set_pid_and_secret_key(pid, clave);
        let nombre = client.metadata().get(CLIENTE).cloned().unwrap_or_default();
        bitacora::escribir(format_args!(
            "{nombre} sql: conectado desde {}",
            client.socket_addr()
        ));
        finish_authentication(client, &DefaultServerParameterProvider::default()).await
    }
}

// ------------------------------------------------------------- solo lectura

/// Rechaza todo lo que no sea una consulta o una sentencia de sesión
/// inofensiva: nada de `COPY ... TO`, `CREATE EXTERNAL TABLE`, `INSERT`...
#[derive(Debug)]
struct SoloLectura;

fn permitida(s: &Statement) -> Result<(), PgWireError> {
    let ok = match s {
        Statement::Query(q) => match q.body.as_ref() {
            SetExpr::Select(sel) => sel.into.is_none(),
            _ => true,
        },
        Statement::Explain { statement, .. } => return permitida(statement),
        Statement::Set(_) => !s.to_string().to_lowercase().contains("datafusion."),
        Statement::ShowVariable { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowCatalogs { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowColumns { .. }
        | Statement::StartTransaction { .. }
        | Statement::Commit { .. }
        | Statement::Rollback { .. }
        | Statement::Declare { .. }
        | Statement::Fetch { .. }
        | Statement::Close { .. }
        | Statement::Discard { .. }
        | Statement::Deallocate { .. } => true,
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        // Solo la clase de sentencia: el texto puede llevar datos.
        let clase: String = s
            .to_string()
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        bitacora::escribir(format_args!("sql: sentencia rechazada ({clase} …)"));
        Err(error_usuario(
            "25006",
            "madriguera es de solo lectura: solo se admiten consultas",
        ))
    }
}

/// Sentencias que no hacen nada en una conexión de solo lectura pero que
/// los clientes envían (SQLAlchemy usa puntos de guardado): se aceptan sin
/// más. Devuelve la etiqueta de respuesta.
fn sin_efecto(s: &Statement) -> Option<&'static str> {
    match s {
        Statement::Savepoint { .. } => Some("SAVEPOINT"),
        Statement::ReleaseSavepoint { .. } => Some("RELEASE"),
        _ => None,
    }
}

fn respuesta(s: &Statement) -> Option<PgWireResult<Response>> {
    if let Some(etiqueta) = sin_efecto(s) {
        return Some(Ok(Response::Execution(Tag::new(etiqueta))));
    }
    permitida(s).err().map(Err)
}

#[async_trait]
impl QueryHook for SoloLectura {
    async fn handle_simple_query(
        &self,
        statement: &Statement,
        _ctx: &SessionContext,
        _client: &mut dyn HookClient,
    ) -> Option<PgWireResult<Response>> {
        respuesta(statement)
    }

    async fn handle_extended_parse_query(
        &self,
        statement: &Statement,
        _ctx: &SessionContext,
        _client: &(dyn ClientInfo + Send + Sync),
    ) -> Option<PgWireResult<LogicalPlan>> {
        if sin_efecto(statement).is_some() {
            return Some(Ok(LogicalPlan::EmptyRelation(EmptyRelation {
                produce_one_row: false,
                schema: Arc::new(DFSchema::empty()),
            })));
        }
        permitida(statement).err().map(Err)
    }

    async fn handle_extended_query(
        &self,
        statement: &Statement,
        _plan: &LogicalPlan,
        _params: &ParamValues,
        _ctx: &SessionContext,
        _client: &mut dyn HookClient,
    ) -> Option<PgWireResult<Response>> {
        respuesta(statement)
    }
}

// ------------------------------------------------------------- sesiones

/// Sesión de DataFusion con las fuentes que ve el cliente, cada una como
/// esquema; la primera es el esquema por omisión.
pub fn sesion(estado: &Arc<Estado>, cliente: Arc<Cliente>) -> Result<SessionContext, String> {
    let mut fuentes: Vec<String> = estado
        .fuentes
        .fuentes()
        .filter(|f| cliente.puede(f.nombre))
        .map(|f| f.nombre.to_string())
        .collect();
    fuentes.sort();
    let por_omision = fuentes.first().cloned().unwrap_or_else(|| "public".into());
    let config = SessionConfig::new()
        .with_information_schema(true)
        .with_default_catalog_and_schema(CATALOGO, por_omision.to_lowercase());
    let mut ctx = SessionContext::new_with_config(config);
    let catalogo = ctx
        .catalog(CATALOGO)
        .ok_or("no se creó el catálogo por omisión")?;
    for f in fuentes {
        let esquema = EsquemaFuente::new(Arc::clone(estado), Arc::clone(&cliente), f.clone());
        catalogo
            .register_schema(&f.to_lowercase(), Arc::new(esquema))
            .map_err(|e| e.to_string())?;
    }
    datafusion_postgres::datafusion_pg_functions::register_all(&mut ctx);
    setup_pg_catalog(&ctx, CATALOGO, EmptyContextProvider).map_err(|e| e.to_string())?;
    ctx.register_udf(version());
    ctx.register_udf(to_regtype());
    Ok(ctx)
}

/// `version()` con el formato de PostgreSQL: SQLAlchemy y otros clientes
/// extraen de ahí el número de versión.
fn version() -> ScalarUDF {
    let texto = format!(
        "PostgreSQL 16.0 (Madriguera {}, Apache DataFusion)",
        env!("CARGO_PKG_VERSION")
    );
    create_udf(
        "version",
        vec![],
        DataType::Utf8,
        Volatility::Immutable,
        Arc::new(move |_| {
            Ok(ColumnarValue::Scalar(ScalarValue::Utf8(Some(
                texto.clone(),
            ))))
        }),
    )
}

/// `to_regtype(nombre)`: siempre NULL (tipo inexistente). psycopg lo usa
/// para buscar tipos de extensiones como `hstore`.
fn to_regtype() -> ScalarUDF {
    create_udf(
        "to_regtype",
        vec![DataType::Utf8],
        DataType::Int32,
        Volatility::Immutable,
        Arc::new(|_| Ok(ColumnarValue::Scalar(ScalarValue::Int32(None)))),
    )
}

/// Servicio de una sesión. Con `escritura`, el gancho que escribe va
/// primero: ve `INSERT`/`UPDATE`/`DELETE` antes que `SoloLectura` y
/// `ROLLBACK` antes que el gancho de transacciones.
fn servicio(ctx: SessionContext, escritura: Option<Escritura>) -> DfSessionService {
    let mut ganchos: Vec<Arc<dyn QueryHook>> = Vec::new();
    if let Some(e) = escritura {
        ganchos.push(Arc::new(e));
    }
    ganchos.extend([
        Arc::new(SoloLectura) as Arc<dyn QueryHook>,
        Arc::new(CursorStatementHook),
        Arc::new(SetShowHook),
        Arc::new(TransactionStatementHook),
    ]);
    DfSessionService::new_with_hooks(Arc::new(ctx), ganchos)
}

/// Reparte cada consulta a la sesión del cliente de la conexión.
pub struct Consultas {
    estado: Arc<Estado>,
    sesiones: Mutex<HashMap<String, Arc<DfSessionService>>>,
    analizador: Arc<Analizador>,
}

impl Consultas {
    fn de<C: ClientInfo + ?Sized>(&self, client: &C) -> PgWireResult<Arc<DfSessionService>> {
        let nombre = client
            .metadata()
            .get(CLIENTE)
            .cloned()
            .ok_or_else(|| error_usuario("28000", "conexión sin autenticar"))?;
        let mut sesiones = self.sesiones.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = sesiones.get(&nombre) {
            return Ok(Arc::clone(s));
        }
        let cliente = if nombre == "local" && self.estado.servidor.sin_autenticacion {
            Cliente {
                nombre: "local".into(),
                token_sha256: String::new(),
                fuentes: vec!["*".into()],
                restricciones: Vec::new(),
                escribir: Vec::new(),
            }
        } else {
            self.estado
                .servidor
                .clientes
                .iter()
                .find(|c| c.nombre == nombre)
                .cloned()
                .ok_or_else(|| error_usuario("28000", "cliente desconocido"))?
        };
        let cliente = Arc::new(cliente);
        let ctx = sesion(&self.estado, Arc::clone(&cliente))
            .map_err(|e| error_usuario("XX000", format!("no se pudo crear la sesión: {e}")))?;
        let escritura = Escritura::nueva(Arc::clone(&self.estado), cliente);
        let s = Arc::new(servicio(ctx, Some(escritura)));
        sesiones.insert(nombre, Arc::clone(&s));
        Ok(s)
    }
}

#[async_trait]
impl SimpleQueryHandler for Consultas {
    async fn do_query<C>(&self, client: &mut C, query: &str) -> PgWireResult<Vec<Response>>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let s = self.de(client)?;
        SimpleQueryHandler::do_query(s.as_ref(), client, query).await
    }
}

type Sentencia = <DfSessionService as ExtendedQueryHandler>::Statement;

#[async_trait]
impl ExtendedQueryHandler for Consultas {
    type Statement = Sentencia;
    type QueryParser = Analizador;

    fn query_parser(&self) -> Arc<Self::QueryParser> {
        Arc::clone(&self.analizador)
    }

    async fn do_query<C>(
        &self,
        client: &mut C,
        portal: &Portal<Self::Statement>,
        max_rows: usize,
    ) -> PgWireResult<Response>
    where
        C: ClientInfo + ClientPortalStore + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::PortalStore: PortalStore<Statement = Self::Statement>,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        let s = self.de(client)?;
        // Para un `RETURNING`: los ganchos no reciben el formato del portal.
        client.metadata_mut().insert(
            FORMATO.into(),
            formato_a_texto(&portal.result_column_format),
        );
        ExtendedQueryHandler::do_query(s.as_ref(), client, portal, max_rows).await
    }
}

/// Analiza cada sentencia con la sesión del cliente.
pub struct Analizador {
    consultas: std::sync::Weak<Consultas>,
    /// Para describir sentencias ya analizadas (no depende de la sesión).
    neutro: Arc<Parser>,
}

#[async_trait]
impl QueryParser for Analizador {
    type Statement = Sentencia;

    async fn parse_sql<C>(
        &self,
        client: &C,
        sql: &str,
        types: &[Option<Type>],
    ) -> PgWireResult<Option<Self::Statement>>
    where
        C: ClientInfo + Unpin + Send + Sync,
    {
        let consultas = self
            .consultas
            .upgrade()
            .ok_or_else(|| error_usuario("XX000", "el servidor se está cerrando"))?;
        let s = consultas.de(client)?;
        s.query_parser().parse_sql(client, sql, types).await
    }

    fn get_parameter_types(&self, stmt: &Self::Statement) -> PgWireResult<Vec<Type>> {
        self.neutro.get_parameter_types(stmt)
    }

    fn get_result_schema(
        &self,
        stmt: &Self::Statement,
        column_format: Option<&Format>,
    ) -> PgWireResult<Vec<FieldInfo>> {
        self.neutro.get_result_schema(stmt, column_format)
    }
}

// ------------------------------------------------------------- manejadores

pub struct Manejadores {
    inicio: Arc<Inicio>,
    consultas: Arc<Consultas>,
}

impl Manejadores {
    pub fn nuevos(estado: Arc<Estado>, tls: bool) -> Self {
        let consultas = Arc::new_cyclic(|debil| Consultas {
            estado: Arc::clone(&estado),
            sesiones: Mutex::new(HashMap::new()),
            analizador: Arc::new(Analizador {
                consultas: debil.clone(),
                neutro: servicio(SessionContext::new(), None).query_parser(),
            }),
        });
        Self {
            inicio: Arc::new(Inicio { estado, tls }),
            consultas,
        }
    }
}

impl PgWireServerHandlers for Manejadores {
    fn simple_query_handler(&self) -> Arc<impl SimpleQueryHandler> {
        Arc::clone(&self.consultas)
    }

    fn extended_query_handler(&self) -> Arc<impl ExtendedQueryHandler> {
        Arc::clone(&self.consultas)
    }

    fn startup_handler(&self) -> Arc<impl StartupHandler> {
        Arc::clone(&self.inicio)
    }
}
