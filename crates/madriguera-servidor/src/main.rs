//! `madriguera-servidor`: API HTTP/JSON y protocolo PostgreSQL para la red local.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use madriguera::Configuracion;
use madriguera_servidor::config::{sha256_hex, token_nuevo, SeccionServidor};
use madriguera_servidor::{app, bitacora, cerrar_inactivas_periodicamente, Estado};

#[cfg(windows)]
mod servicio;

/// Servidor HTTP/JSON y PostgreSQL de Madriguera (escritura solo en fuentes de pruebas).
///
/// Usa el mismo archivo de configuración que la línea de comandos: las
/// fuentes en [fuentes.*] y el servidor en [servidor].
#[derive(Parser)]
#[command(name = "madriguera-servidor", version)]
struct Cli {
    /// Archivo de configuración. Por omisión, MADRIGUERA_CONFIG o
    /// ./madriguera.toml.
    #[arg(long, short = 'c', global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    comando: Option<Comando>,
}

#[derive(Subcommand)]
enum Comando {
    /// Inicia el servidor (acción por omisión).
    Servir,
    /// Comprueba la configuración y muestra qué expondría el servidor.
    Comprobar,
    /// Genera un token para un cliente y la entrada para la configuración.
    Token {
        /// Nombre del cliente (p. ej. laravel).
        #[arg(long)]
        nombre: String,
        /// Fuentes permitidas, separadas por comas; "*" para todas.
        #[arg(long, default_value = "*")]
        fuentes: String,
    },
    /// Servicio nativo de Windows (ejecutar como administrador).
    Servicio {
        #[command(subcommand)]
        accion: AccionServicio,
    },
}

#[derive(Subcommand)]
enum AccionServicio {
    /// Registra el servicio con arranque automático y la configuración
    /// indicada con -c (o MADRIGUERA_CONFIG, o ./madriguera.toml).
    Instalar {
        #[arg(long, default_value = "Madriguera")]
        nombre: String,
    },
    /// Detiene y elimina el servicio.
    Desinstalar {
        #[arg(long, default_value = "Madriguera")]
        nombre: String,
    },
    /// Lo usa Windows al arrancar el servicio; no ejecutar a mano.
    #[command(hide = true)]
    Ejecutar {
        #[arg(long, default_value = "Madriguera")]
        nombre: String,
    },
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let config = cli.config.as_deref();
    let resultado = match cli.comando.unwrap_or(Comando::Servir) {
        Comando::Token { nombre, fuentes } => token(&nombre, &fuentes),
        Comando::Comprobar => cargar(config).map(|(r, f, s)| comprobar(&r, &f, &s)),
        Comando::Servir => arrancar(config, axum_server::Handle::new(), false),
        Comando::Servicio { accion } => servicio(config, accion),
    };
    match resultado {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn ruta_config(explicita: Option<&Path>) -> Res<PathBuf> {
    if let Some(r) = explicita {
        return Ok(r.to_path_buf());
    }
    if let Some(r) = std::env::var_os("MADRIGUERA_CONFIG") {
        return Ok(PathBuf::from(r));
    }
    let local = PathBuf::from("madriguera.toml");
    if local.is_file() {
        return Ok(local);
    }
    Err(
        "no hay archivo de configuración (usar --config, MADRIGUERA_CONFIG o ./madriguera.toml)"
            .into(),
    )
}

fn cargar(explicita: Option<&Path>) -> Res<(PathBuf, Configuracion, SeccionServidor)> {
    let ruta = ruta_config(explicita)?;
    let fuentes = Configuracion::cargar(&ruta)?;
    let servidor = SeccionServidor::cargar(&ruta, &fuentes)?;
    Ok((ruta, fuentes, servidor))
}

fn token(nombre: &str, fuentes: &str) -> Res<()> {
    let t = token_nuevo()?;
    let lista: Vec<String> = fuentes
        .split(',')
        .map(|f| format!("{:?}", f.trim()))
        .collect();
    println!("Token para {nombre} (se muestra una sola vez; guardarlo en el cliente):\n");
    println!("    {t}\n");
    println!("Añadir a la configuración del servidor (solo se guarda el hash):\n");
    println!("[[servidor.clientes]]");
    println!("nombre = {nombre:?}");
    println!("token_sha256 = \"{}\"", sha256_hex(&t));
    println!("fuentes = [{}]", lista.join(", "));
    Ok(())
}

fn comprobar(ruta: &Path, fuentes: &Configuracion, s: &SeccionServidor) {
    println!("configuración  {}", ruta.display());
    println!("escuchar       {}", s.escuchar);
    println!(
        "tls            {}",
        s.tls
            .as_ref()
            .map_or("no".to_string(), |t| t.certificado.display().to_string())
    );
    println!(
        "sql            {}",
        s.sql.map_or("no".to_string(), |d| d.to_string())
    );
    println!(
        "registro       {}",
        s.registro
            .as_ref()
            .map_or("stderr".to_string(), |r| r.display().to_string())
    );
    println!(
        "límites        {} consultas a la vez, {} registros por respuesta, cierre de tablas tras {} s",
        s.max_concurrentes, s.max_registros, s.cerrar_inactivas_segundos
    );
    for f in fuentes.fuentes() {
        println!("fuente         {} -> {}", f.nombre, f.carpeta().display());
    }
    if s.sin_autenticacion {
        println!("clientes       sin autenticación (solo este equipo)");
    }
    for c in &s.clientes {
        println!("cliente        {} -> {}", c.nombre, c.fuentes.join(", "));
        for r in &c.restricciones {
            let (modo, lista) = match (&r.ocultar, &r.permitir) {
                (Some(l), _) => ("oculta", l),
                (None, Some(l)) => ("solo ve", l),
                (None, None) => continue,
            };
            println!("  {}: {modo} {}", r.tabla, lista.join(", "));
        }
    }
    for a in avisos(s) {
        println!("aviso          {a}");
    }
}

fn avisos(s: &SeccionServidor) -> Vec<String> {
    let mut v = Vec::new();
    if !s.escuchar.ip().is_loopback() && s.tls.is_none() {
        v.push("escucha en la red sin TLS: los datos y los tokens viajan sin cifrar".to_string());
    }
    if s.sql.is_some_and(|d| !d.ip().is_loopback()) && s.tls.is_none() {
        v.push(
            "el protocolo PostgreSQL escucha en la red sin TLS: los tokens viajan sin cifrar"
                .to_string(),
        );
    }
    #[cfg(not(feature = "sql"))]
    if s.sql.is_some() {
        v.push(
            "sql está configurado, pero este binario se compiló sin la característica sql"
                .to_string(),
        );
    }
    v
}

#[cfg(windows)]
fn servicio(config: Option<&Path>, accion: AccionServicio) -> Res<()> {
    match accion {
        AccionServicio::Instalar { nombre } => {
            // Se comprueba antes de registrar, y se guarda la ruta absoluta:
            // el servicio arranca en C:\Windows\System32.
            let (ruta, _, s) = cargar(config)?;
            let ruta = std::path::absolute(&ruta)?;
            servicio::instalar(&nombre, &ruta)?;
            println!("servicio {nombre} instalado (arranque automático)");
            println!("configuración  {}", ruta.display());
            println!(
                "registro       {}",
                s.registro
                    .unwrap_or_else(|| registro_por_omision(&ruta))
                    .display()
            );
            println!("cuenta         LocalSystem; para carpetas compartidas, ver docs/SERVIDOR.md");
            println!("iniciar con:   sc start {nombre}");
            Ok(())
        }
        AccionServicio::Desinstalar { nombre } => {
            servicio::desinstalar(&nombre)?;
            println!("servicio {nombre} eliminado");
            Ok(())
        }
        AccionServicio::Ejecutar { nombre } => {
            let ruta = ruta_config(config)?;
            servicio::ejecutar(&nombre, &ruta)
        }
    }
}

#[cfg(not(windows))]
fn servicio(_config: Option<&Path>, _accion: AccionServicio) -> Res<()> {
    Err(
        "el servicio nativo es solo para Windows; en Linux, usar una unidad de systemd \
         (ver docs/SERVIDOR.md)"
            .into(),
    )
}

fn registro_por_omision(config: &Path) -> PathBuf {
    config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("madriguera-servidor.log")
}

/// Carga la configuración, abre el registro y sirve hasta que `handle`
/// pida el cierre. En consola, Ctrl+C lo pide; como servicio, Windows.
fn arrancar(
    config: Option<&Path>,
    handle: axum_server::Handle<SocketAddr>,
    como_servicio: bool,
) -> Res<()> {
    let (ruta, fuentes, servidor) = match cargar(config) {
        Ok(c) => c,
        Err(e) => {
            // Como servicio no hay consola: se deja constancia junto a la
            // configuración.
            if let (true, Ok(r)) = (como_servicio, ruta_config(config)) {
                if bitacora::a_archivo(&registro_por_omision(&r)).is_ok() {
                    bitacora::escribir(format_args!("error: {e}"));
                }
            }
            return Err(e);
        }
    };
    let registro = servidor
        .registro
        .clone()
        .or_else(|| como_servicio.then(|| registro_por_omision(&ruta)));
    if let Some(r) = &registro {
        bitacora::a_archivo(r)?;
    }
    let resultado = servir(&ruta, fuentes, servidor, handle, !como_servicio);
    if let Err(e) = &resultado {
        if registro.is_some() {
            bitacora::escribir(format_args!("error: {e}"));
        }
    }
    resultado
}

fn servir(
    ruta: &Path,
    fuentes: Configuracion,
    servidor: SeccionServidor,
    handle: axum_server::Handle<SocketAddr>,
    ctrl_c: bool,
) -> Res<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let direccion = servidor.escuchar;
        let tls = servidor.tls.clone();
        for a in avisos(&servidor) {
            bitacora::escribir(format_args!("aviso: {a}"));
        }
        #[cfg(feature = "sql")]
        let sql = servidor.sql;
        let estado = Estado::nuevo(fuentes, servidor);
        tokio::spawn(cerrar_inactivas_periodicamente(estado.clone()));
        #[cfg(feature = "sql")]
        let tarea_sql = match sql {
            Some(direccion) => {
                let e = estado.clone();
                let t = tls.clone();
                let h = handle.clone();
                Some(tokio::spawn(async move {
                    let tls = t
                        .as_ref()
                        .map(|t| (t.certificado.as_path(), t.clave.as_path()));
                    if let Err(e) = madriguera_servidor::sql::servir(e, direccion, tls).await {
                        bitacora::escribir(format_args!("error: {e}"));
                        // Sin la mitad del servicio, mejor detenerse que
                        // seguir a medias.
                        h.shutdown();
                    }
                }))
            }
            None => None,
        };
        let rutas = app(estado);
        if ctrl_c {
            let h = handle.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                bitacora::escribir("cerrando…");
                h.graceful_shutdown(Some(Duration::from_secs(10)));
            });
        }
        bitacora::escribir(format_args!(
            "madriguera-servidor {} escuchando en {}://{direccion} (configuración {})",
            env!("CARGO_PKG_VERSION"),
            if tls.is_some() { "https" } else { "http" },
            ruta.display()
        ));
        match tls {
            Some(t) => {
                let cfg =
                    axum_server::tls_rustls::RustlsConfig::from_pem_file(&t.certificado, &t.clave)
                        .await
                        .map_err(|e| format!("certificado o clave TLS: {e}"))?;
                axum_server::bind_rustls(direccion, cfg)
                    .handle(handle)
                    .serve(rutas.into_make_service())
                    .await?;
            }
            None => {
                axum_server::bind(direccion)
                    .handle(handle)
                    .serve(rutas.into_make_service())
                    .await?;
            }
        }
        #[cfg(feature = "sql")]
        if let Some(t) = tarea_sql {
            t.abort();
        }
        bitacora::escribir("detenido");
        Ok(())
    })
}
