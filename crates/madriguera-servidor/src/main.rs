//! `madriguera-servidor`: API HTTP/JSON de solo lectura para la red local.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use madriguera::Configuracion;
use madriguera_servidor::config::{sha256_hex, token_nuevo, SeccionServidor};
use madriguera_servidor::{app, cerrar_inactivas_periodicamente, Estado};

/// Servidor HTTP/JSON de Madriguera (solo lectura).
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
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let resultado = match cli.comando.unwrap_or(Comando::Servir) {
        Comando::Token { nombre, fuentes } => token(&nombre, &fuentes),
        Comando::Comprobar => cargar(cli.config.as_deref()).map(|(r, f, s)| comprobar(&r, &f, &s)),
        Comando::Servir => cargar(cli.config.as_deref()).and_then(|(r, f, s)| servir(&r, f, s)),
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
    v
}

fn servir(ruta: &Path, fuentes: Configuracion, servidor: SeccionServidor) -> Res<()> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let direccion = servidor.escuchar;
        let tls = servidor.tls.clone();
        for a in avisos(&servidor) {
            eprintln!("aviso: {a}");
        }
        let estado = Estado::nuevo(fuentes, servidor);
        tokio::spawn(cerrar_inactivas_periodicamente(estado.clone()));
        let rutas = app(estado);
        let handle = axum_server::Handle::new();
        let h = handle.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            eprintln!("cerrando…");
            h.graceful_shutdown(Some(Duration::from_secs(10)));
        });
        eprintln!(
            "madriguera-servidor {} escuchando en {}://{direccion} (configuración {})",
            env!("CARGO_PKG_VERSION"),
            if tls.is_some() { "https" } else { "http" },
            ruta.display()
        );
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
        Ok(())
    })
}
