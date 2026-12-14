//! `madriguera`: inspeccionar y exportar tablas FoxPro desde la línea de comandos.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand, ValueEnum};
use madriguera::dbf::{Campo, Registro, Tabla};
use madriguera::expr::Tipo;
use madriguera::indice::{valor_desde_texto, InformeValidacion, TagIndice};
use madriguera::{
    Auditoria, Codepage, Configuracion, Criterio, Direccion, Ejecucion, Escritor, ModoBusqueda,
    OpcionesApertura, Relacion, Sobre, Valor, Via,
};
use serde_json::{json, Map, Value};

/// Inspecciona y exporta tablas Visual FoxPro (DBF, FPT) en disco local o red.
///
/// Una TABLA puede ser una ruta a un archivo .dbf o un nombre calificado
/// `fuente.tabla` definido en el archivo de configuración.
#[derive(Parser)]
#[command(name = "madriguera", version)]
struct Cli {
    /// Archivo de configuración de fuentes. Por omisión, la variable
    /// MADRIGUERA_CONFIG o ./madriguera.toml si existe.
    #[arg(long, short = 'c', global = true)]
    config: Option<PathBuf>,

    /// Codepage para tablas sin marca en la cabecera (p. ej. cp1252, cp850).
    #[arg(long, global = true)]
    codepage: Option<String>,

    #[command(subcommand)]
    comando: Comando,
}

#[derive(Subcommand)]
enum Comando {
    /// Muestra la estructura y el estado físico de una tabla.
    Inspeccionar {
        tabla: String,
        /// Salida en JSON.
        #[arg(long)]
        json: bool,
    },
    /// Exporta los registros de una tabla.
    Volcar {
        tabla: String,
        #[arg(long, value_enum, default_value_t = FormatoSalida::Jsonl)]
        formato: FormatoSalida,
        /// Máximo de registros a escribir.
        #[arg(long)]
        limite: Option<u64>,
        /// Primer registro (RECNO, base 1).
        #[arg(long, default_value_t = 1)]
        desde: u32,
        /// Omite los registros borrados lógicamente.
        #[arg(long)]
        sin_borrados: bool,
    },
    /// Lista los tags del índice CDX estructural de una tabla.
    Indices {
        tabla: String,
        #[arg(long)]
        json: bool,
    },
    /// Busca registros por un campo o por un tag, usando el índice si se puede.
    ///
    /// El valor se interpreta según el tipo del campo o de la expresión del
    /// tag: texto tal cual, números con punto decimal, fechas AAAA-MM-DD,
    /// fecha y hora AAAA-MM-DDTHH:MM:SS, lógicos T/F. Los textos se comparan
    /// como en el índice: se rellenan con espacios y distinguen mayúsculas.
    Buscar {
        tabla: String,
        /// Campo por el que buscar (se usa un tag cuya expresión sea el
        /// campo), o nombre del tag si se indica --tag.
        campo: String,
        /// Valor buscado; con --hasta, inicio del rango (vacío: sin inicio).
        #[arg(allow_negative_numbers = true)]
        valor: String,
        /// CAMPO es el nombre de un tag: se busca sobre su expresión (p. ej.
        /// UPPER(NOMBRE)). Un tag FOR o UNIQUE solo se usa así, y da sus
        /// registros, como SET ORDER TO en VFP.
        #[arg(long)]
        tag: bool,
        /// Fin del rango, incluido.
        #[arg(long, conflicts_with = "prefijo", allow_negative_numbers = true)]
        hasta: Option<String>,
        /// El valor es un prefijo de texto.
        #[arg(long)]
        prefijo: bool,
        #[arg(long, value_enum, default_value_t = Modo::Auto)]
        modo: Modo,
        #[arg(long, value_enum, default_value_t = FormatoSalida::Jsonl)]
        formato: FormatoSalida,
        #[arg(long)]
        sin_borrados: bool,
    },
    /// Compara cada entrada de los tags con la clave calculada de los datos.
    ///
    /// Lee el índice y la tabla completos. Sale con error si algún tag no
    /// coincide con los datos.
    ValidarIndice {
        tabla: String,
        /// Solo este tag.
        #[arg(long)]
        tag: Option<String>,
        /// Máximo de discrepancias detalladas por tag.
        #[arg(long, default_value_t = 10)]
        detalle: usize,
    },
    /// Lista las relaciones de una fuente o de una tabla (`fuente.tabla`):
    /// las del DBC, las del código de integridad referencial y las declaradas
    /// con [[relacion]] en la configuración.
    Relaciones {
        /// `fuente` o `fuente.tabla`.
        objetivo: String,
        #[arg(long)]
        json: bool,
    },
    /// Registros hijos de un registro, por sus relaciones.
    Hijos {
        /// `fuente.tabla` del registro padre.
        tabla: String,
        #[arg(long)]
        recno: u32,
        /// Solo esta relación (por omisión, todas en las que la tabla es padre).
        #[arg(long)]
        relacion: Option<String>,
        #[arg(long, value_enum, default_value_t = FormatoSalida::Jsonl)]
        formato: FormatoSalida,
    },
    /// Registro padre de un registro, por sus relaciones.
    Padre {
        /// `fuente.tabla` del registro hijo.
        tabla: String,
        #[arg(long)]
        recno: u32,
        /// Solo esta relación (por omisión, todas en las que la tabla es hija).
        #[arg(long)]
        relacion: Option<String>,
        #[arg(long, value_enum, default_value_t = FormatoSalida::Jsonl)]
        formato: FormatoSalida,
    },
    /// Comprueba las relaciones contra los datos: cuenta los hijos vivos sin
    /// padre vivo. Sale con error si hay alguno.
    ValidarRelaciones {
        fuente: String,
        /// Solo esta relación.
        #[arg(long)]
        relacion: Option<String>,
    },
    /// Lista las fuentes configuradas y, opcionalmente, sus tablas.
    Fuentes {
        #[arg(long)]
        tablas: bool,
    },
    /// Muestra qué se puede escribir en una tabla de una fuente de pruebas y
    /// por qué no lo demás (índices, triggers y reglas del DBC, memos).
    Escribible {
        /// Tabla `fuente.tabla` de una fuente con modo = "escritura".
        tabla: String,
        #[arg(long)]
        json: bool,
    },
    /// Cambia campos de un registro (REPLACE). Sin --aplicar solo simula.
    ///
    /// Los valores se escriben como en `buscar` (fechas AAAA-MM-DD, lógicos
    /// T/F...); `CAMPO=` deja el campo en blanco y `CAMPO=NULL` lo pone a NULL.
    /// En un memo, `CAMPO=` lo deja sin memo.
    Cambiar {
        tabla: String,
        #[command(flatten)]
        localizar: Localizar,
        /// CAMPO=valor; se puede repetir.
        #[arg(
            long = "poner",
            value_name = "CAMPO=VALOR",
            required_unless_present = "poner_archivo"
        )]
        poner: Vec<String>,
        /// CAMPO=ruta: el contenido de un archivo para un memo (texto UTF-8;
        /// en un memo binario, los bytes tal cual). Se puede repetir.
        #[arg(long = "poner-archivo", value_name = "CAMPO=RUTA")]
        poner_archivo: Vec<String>,
        #[command(flatten)]
        aplicar: Aplicar,
    },
    /// Añade un registro (INSERT). Sin --aplicar solo simula.
    ///
    /// Los campos que no se dan quedan en blanco (no NULL, como VFP con SET
    /// NULL OFF); los autoincrementales toman el siguiente valor. Los valores,
    /// como en `cambiar`.
    Agregar {
        tabla: String,
        /// CAMPO=valor; se puede repetir. Sin ninguno, un registro en blanco
        /// (APPEND BLANK).
        #[arg(long = "poner", value_name = "CAMPO=VALOR")]
        poner: Vec<String>,
        /// CAMPO=ruta: el contenido de un archivo para un memo.
        #[arg(long = "poner-archivo", value_name = "CAMPO=RUTA")]
        poner_archivo: Vec<String>,
        #[command(flatten)]
        aplicar: Aplicar,
    },
    /// Baja lógica de un registro (DELETE). Sin --aplicar solo simula.
    Borrar {
        tabla: String,
        #[command(flatten)]
        localizar: Localizar,
        #[command(flatten)]
        aplicar: Aplicar,
    },
    /// Recupera un registro borrado (RECALL). Sin --aplicar solo simula.
    Recuperar {
        tabla: String,
        #[command(flatten)]
        localizar: Localizar,
        #[command(flatten)]
        aplicar: Aplicar,
    },
}

/// Cómo localizar el registro a escribir.
#[derive(clap::Args)]
#[group(required = true, multiple = false)]
struct Localizar {
    /// Número de registro físico (RECNO).
    #[arg(long)]
    recno: Option<u32>,
    /// CAMPO=valor que debe identificar exactamente un registro (se busca
    /// por índice si hay tag, verificando contra los datos).
    #[arg(long, value_name = "CAMPO=VALOR")]
    donde: Option<String>,
}

#[derive(clap::Args)]
struct Aplicar {
    /// Escribir de verdad. Sin esta opción solo se muestra el resultado.
    #[arg(long)]
    aplicar: bool,
    /// Registro de auditoría (JSONL) al que se añade cada escritura. Por
    /// omisión, madriguera-auditoria.jsonl junto al archivo de configuración.
    #[arg(long)]
    auditoria: Option<PathBuf>,
    /// Segundos que se espera a que FoxPro suelte un registro, la cabecera,
    /// el índice o el memo que hay que escribir. Pasado ese tiempo no se
    /// escribe nada.
    #[arg(long, value_name = "SEGUNDOS", default_value_t = 3.0)]
    espera_bloqueo: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operacion {
    Cambiar,
    Borrar,
    Recuperar,
}

impl Operacion {
    fn nombre(self) -> &'static str {
        match self {
            Operacion::Cambiar => "cambiar",
            Operacion::Borrar => "borrar",
            Operacion::Recuperar => "recuperar",
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Modo {
    /// Índice si se puede; si no, o si falla, recorrido completo.
    Auto,
    /// Solo índice; error si no se puede usar.
    Indice,
    /// Índice y recorrido; error si no coinciden.
    Verificar,
    /// Solo recorrido completo.
    Recorrido,
}

impl From<Modo> for ModoBusqueda {
    fn from(m: Modo) -> Self {
        match m {
            Modo::Auto => ModoBusqueda::Auto,
            Modo::Indice => ModoBusqueda::Indice,
            Modo::Verificar => ModoBusqueda::Verificar,
            Modo::Recorrido => ModoBusqueda::Recorrido,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatoSalida {
    /// Una línea JSON por registro.
    Jsonl,
    Csv,
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let cli = Cli::parse();
    match ejecutar(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if es_tuberia_rota(e.as_ref()) {
                // Salida cortada por `| head`: no es un error.
                return ExitCode::SUCCESS;
            }
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn es_tuberia_rota(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut actual = Some(e);
    while let Some(err) = actual {
        if let Some(io) = err.downcast_ref::<io::Error>() {
            if io.kind() == io::ErrorKind::BrokenPipe {
                return true;
            }
        }
        if let Some(csv) = err.downcast_ref::<csv::Error>() {
            if let csv::ErrorKind::Io(io) = csv.kind() {
                if io.kind() == io::ErrorKind::BrokenPipe {
                    return true;
                }
            }
        }
        if let Some(js) = err.downcast_ref::<serde_json::Error>() {
            if js.io_error_kind() == Some(io::ErrorKind::BrokenPipe) {
                return true;
            }
        }
        actual = err.source();
    }
    false
}

fn ejecutar(cli: Cli) -> Res<()> {
    let codepage = cli
        .codepage
        .as_deref()
        .map(str::parse::<Codepage>)
        .transpose()?;
    let config = cargar_config(cli.config.as_deref())?;
    match cli.comando {
        Comando::Inspeccionar { tabla, json } => {
            let t = abrir(&tabla, config.as_ref(), codepage)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&inspeccion_json(&t))?);
            } else {
                imprimir_inspeccion(&t)?;
            }
        }
        Comando::Volcar {
            tabla,
            formato,
            limite,
            desde,
            sin_borrados,
        } => {
            let t = abrir(&tabla, config.as_ref(), codepage)?;
            volcar(&t, formato, limite, desde, sin_borrados)?;
        }
        Comando::Indices { tabla, json } => {
            let t = abrir(&tabla, config.as_ref(), codepage)?;
            listar_indices(&t, json)?;
        }
        Comando::Buscar {
            tabla,
            campo,
            valor,
            tag,
            hasta,
            prefijo,
            modo,
            formato,
            sin_borrados,
        } => {
            let t = abrir(&tabla, config.as_ref(), codepage)?;
            let sobre = if tag {
                Sobre::Tag(&campo)
            } else {
                Sobre::Campo(&campo)
            };
            let tipo = t.tipo_busqueda(sobre)?;
            let criterio = if prefijo {
                Criterio::Prefijo(valor)
            } else if let Some(hasta) = hasta {
                let extremo = |v: &str| -> Res<Option<Valor>> {
                    if v.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(valor_desde_texto(tipo, v)?))
                    }
                };
                Criterio::Rango {
                    desde: extremo(&valor)?,
                    hasta: extremo(&hasta)?,
                }
            } else {
                Criterio::Igual(valor_desde_texto(tipo, &valor)?)
            };
            let inicio = Instant::now();
            let b = t.buscar(sobre, &criterio, modo.into())?;
            let duracion = inicio.elapsed();
            let total = b.registros.len();
            let registros = b
                .registros
                .into_iter()
                .filter(|r| !(sin_borrados && r.borrado))
                .map(Ok);
            escribir_registros(&t, registros, formato)?;
            let via = match &b.via {
                Via::Indice { tag } => format!("índice (tag {tag})"),
                Via::Verificada { tag } => format!("índice verificado con recorrido (tag {tag})"),
                Via::Recorrido { motivo } => format!("recorrido completo: {motivo}"),
            };
            eprintln!("{total} registros en {duracion:.2?} por {via}");
        }
        Comando::ValidarIndice {
            tabla,
            tag,
            detalle,
        } => {
            let t = abrir(&tabla, config.as_ref(), codepage)?;
            validar_indice(&t, tag.as_deref(), detalle)?;
        }
        Comando::Relaciones { objetivo, json } => {
            let cfg = config_obligatoria(config)?;
            let rels = if objetivo.contains('.') {
                cfg.relaciones_de(&objetivo)?
            } else {
                cfg.relaciones(&objetivo)?
            };
            mostrar_relaciones(&rels, json)?;
        }
        Comando::Hijos {
            tabla,
            recno,
            relacion,
            formato,
        } => {
            let cfg = config_obligatoria(config)?;
            navegar(
                &cfg,
                &tabla,
                recno,
                Direccion::Hijos,
                relacion.as_deref(),
                formato,
            )?;
        }
        Comando::Padre {
            tabla,
            recno,
            relacion,
            formato,
        } => {
            let cfg = config_obligatoria(config)?;
            navegar(
                &cfg,
                &tabla,
                recno,
                Direccion::Padre,
                relacion.as_deref(),
                formato,
            )?;
        }
        Comando::ValidarRelaciones { fuente, relacion } => {
            let cfg = config_obligatoria(config)?;
            validar_relaciones(&cfg, &fuente, relacion.as_deref())?;
        }
        Comando::Fuentes { tablas } => {
            let Some(cfg) = config else {
                return Err(
                    "no hay archivo de configuración (usar --config o madriguera.toml)".into(),
                );
            };
            listar_fuentes(&cfg, tablas)?;
        }
        Comando::Escribible { tabla, json } => {
            let e = abrir_escritura(&tabla, config.as_ref())?;
            mostrar_escribible(&e, json)?;
        }
        Comando::Cambiar {
            tabla,
            localizar,
            mut poner,
            poner_archivo,
            aplicar,
        } => {
            // Los archivos se leen antes de abrir nada; se marcan con un
            // prefijo que no puede aparecer en un nombre de campo.
            for p in poner_archivo {
                let (c, ruta) = partir_asignacion(&p)?;
                poner.push(format!("{c}={PREFIJO_ARCHIVO}{ruta}"));
            }
            let ruta_config = ruta_config(cli.config.as_deref());
            escribir(
                &tabla,
                config.as_ref(),
                ruta_config.as_deref(),
                Operacion::Cambiar,
                &localizar,
                &poner,
                &aplicar,
            )?;
        }
        Comando::Agregar {
            tabla,
            mut poner,
            poner_archivo,
            aplicar,
        } => {
            for p in poner_archivo {
                let (c, ruta) = partir_asignacion(&p)?;
                poner.push(format!("{c}={PREFIJO_ARCHIVO}{ruta}"));
            }
            let ruta_config = ruta_config(cli.config.as_deref());
            agregar(
                &tabla,
                config.as_ref(),
                ruta_config.as_deref(),
                &poner,
                &aplicar,
            )?;
        }
        Comando::Borrar {
            tabla,
            localizar,
            aplicar,
        } => {
            let ruta_config = ruta_config(cli.config.as_deref());
            escribir(
                &tabla,
                config.as_ref(),
                ruta_config.as_deref(),
                Operacion::Borrar,
                &localizar,
                &[],
                &aplicar,
            )?;
        }
        Comando::Recuperar {
            tabla,
            localizar,
            aplicar,
        } => {
            let ruta_config = ruta_config(cli.config.as_deref());
            escribir(
                &tabla,
                config.as_ref(),
                ruta_config.as_deref(),
                Operacion::Recuperar,
                &localizar,
                &[],
                &aplicar,
            )?;
        }
    }
    Ok(())
}

/// Ruta del archivo de configuración que usa [`cargar_config`].
fn ruta_config(explicita: Option<&Path>) -> Option<PathBuf> {
    if let Some(r) = explicita {
        return Some(r.to_path_buf());
    }
    if let Some(r) = std::env::var_os("MADRIGUERA_CONFIG") {
        return Some(PathBuf::from(r));
    }
    let local = Path::new("madriguera.toml");
    local.is_file().then(|| local.to_path_buf())
}

/// Solo `fuente.tabla`: escribir exige una fuente de pruebas configurada.
fn abrir_escritura(tabla: &str, config: Option<&Configuracion>) -> Res<Escritor> {
    let Some(cfg) = config else {
        return Err(
            "escribir requiere un archivo de configuración con una fuente en modo \
                    escritura (usar --config o madriguera.toml)"
                .into(),
        );
    };
    if !tabla.contains('.') || tabla.contains(['/', '\\']) {
        return Err(format!(
            "{tabla:?}: para escribir se indica la tabla como fuente.tabla, no como ruta"
        )
        .into());
    }
    Ok(cfg.abrir_escritura(tabla)?)
}

fn mostrar_escribible(e: &Escritor, json: bool) -> Res<()> {
    let bloqueados = e.campos_bloqueados();
    let libres: Vec<&str> = e
        .tabla()
        .esquema()
        .campos()
        .iter()
        .map(|c| c.nombre.as_str())
        .filter(|n| !bloqueados.contains_key(*n))
        .collect();
    if json {
        let v = e.escribible();
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    println!("tabla            {}", e.tabla().ruta().display());
    match e.bloqueo_cambios() {
        None => println!(
            "cambios          sí, en {} de {} campos",
            libres.len(),
            libres.len() + bloqueados.len()
        ),
        Some(m) => println!("cambios          no: {m}"),
    }
    for c in e.cascada_cambios() {
        println!(
            "  cambiar {} lo propaga a los hijos de {} por {}",
            c.expr_padre, c.hija, c.expr_hija
        );
    }
    match e.bloqueo_bajas() {
        None if e.cascada_bajas().next().is_none() => println!("bajas            sí"),
        None => println!("bajas            sí, en cascada"),
        Some(m) => println!("bajas            no: {m}"),
    }
    for c in e.cascada_bajas() {
        println!(
            "  una baja borra también los hijos de {} por {}",
            c.hija, c.expr_hija
        );
    }
    match e.bloqueo_recuperar() {
        None => println!("recall           sí"),
        Some(m) => println!("recall           no: {m}"),
    }
    match e.bloqueo_altas() {
        None => println!("altas            sí"),
        Some(m) => println!("altas            no: {m}"),
    }
    for (c, m) in e.obligatorios_alta() {
        println!("  un alta debe dar {c}: {m}");
    }
    if e.bloqueo_cambios().is_none() {
        println!();
        println!("campos que se pueden cambiar:");
        println!("  {}", libres.join(" "));
    }
    if !bloqueados.is_empty() {
        println!();
        println!("campos bloqueados:");
        let ancho = bloqueados.keys().map(String::len).max().unwrap_or(0);
        for (c, m) in bloqueados {
            println!("  {c:ancho$}  {m}");
        }
    }
    Ok(())
}

fn partir_asignacion(s: &str) -> Res<(&str, &str)> {
    s.split_once('=')
        .map(|(c, v)| (c.trim(), v))
        .filter(|(c, _)| !c.is_empty())
        .ok_or_else(|| format!("{s:?} no tiene la forma CAMPO=valor").into())
}

/// Marca interna de `--poner-archivo` dentro de la lista de asignaciones.
const PREFIJO_ARCHIVO: &str = "\u{0}archivo:";

/// Interpreta un valor escrito en la línea de comandos para un campo.
fn valor_para(t: &Tabla, campo: &str, texto: &str) -> Res<Valor> {
    let def = t
        .cabecera()
        .campos
        .iter()
        .find(|c| c.nombre.eq_ignore_ascii_case(campo) && !c.es_sistema());
    let es_memo = def.is_some_and(|c| c.tipo.usa_memo());
    let binario = def.is_some_and(|c| c.es_binario());
    if let Some(ruta) = texto.strip_prefix(PREFIJO_ARCHIVO) {
        if !es_memo {
            return Err(format!("--poner-archivo solo sirve para memos; {campo} no lo es").into());
        }
        let bytes = std::fs::read(ruta).map_err(|e| format!("{ruta}: {e}"))?;
        return Ok(if binario {
            Valor::Binario(bytes)
        } else {
            Valor::Texto(
                String::from_utf8(bytes).map_err(|_| format!("{ruta}: el texto no es UTF-8"))?,
            )
        });
    }
    if texto.is_empty() {
        return Ok(Valor::Vacio);
    }
    if texto == "NULL" {
        return Ok(Valor::Nulo);
    }
    if es_memo {
        if binario {
            return Err(format!("{campo} es un memo binario: usar --poner-archivo").into());
        }
        return Ok(Valor::Texto(texto.to_string()));
    }
    let tipo = t.tipo_busqueda(Sobre::Campo(campo))?;
    Ok(valor_desde_texto(tipo, texto)?)
}

fn escribir(
    tabla: &str,
    config: Option<&Configuracion>,
    ruta_config: Option<&Path>,
    op: Operacion,
    localizar: &Localizar,
    poner: &[String],
    aplicar: &Aplicar,
) -> Res<()> {
    let mut e = abrir_escritura(tabla, config)?;
    e.esperar_bloqueos(espera(aplicar)?);
    // Rechazar antes de buscar nada.
    match op {
        Operacion::Cambiar => {
            if let Some(m) = e.bloqueo_cambios() {
                return Err(format!("{tabla}: no se pueden cambiar campos: {m}").into());
            }
        }
        Operacion::Borrar | Operacion::Recuperar => {
            let bloqueo = if op == Operacion::Borrar {
                e.bloqueo_bajas()
            } else {
                e.bloqueo_recuperar()
            };
            if let Some(m) = bloqueo {
                return Err(format!("{tabla}: no se puede {}: {m}", op.nombre()).into());
            }
        }
    }
    let mut campos: Vec<(String, Valor)> = Vec::new();
    for p in poner {
        let (c, v) = partir_asignacion(p)?;
        if let Some(m) = e.campos_bloqueados().get(&c.to_ascii_uppercase()) {
            return Err(format!(
                "el campo {} no se puede cambiar: {m}",
                c.to_ascii_uppercase()
            )
            .into());
        }
        campos.push((c.to_string(), valor_para(e.tabla(), c, v)?));
    }

    let (numero, esperado) = match (&localizar.recno, &localizar.donde) {
        (Some(n), _) => (*n, None),
        (None, Some(donde)) => {
            let (c, v) = partir_asignacion(donde)?;
            let t = e.tabla();
            let tipo = t.tipo_busqueda(Sobre::Campo(c))?;
            let b = t.buscar(
                Sobre::Campo(c),
                &Criterio::Igual(valor_desde_texto(tipo, v)?),
                ModoBusqueda::Auto,
            )?;
            // Se buscan registros vivos, salvo para recuperar.
            let candidatos: Vec<_> = b
                .registros
                .into_iter()
                .filter(|r| r.borrado == (op == Operacion::Recuperar))
                .collect();
            match candidatos.len() {
                1 => {
                    let r = candidatos.into_iter().next().expect("uno");
                    (r.numero, Some(r))
                }
                0 => {
                    return Err(format!(
                        "ningún registro {}cumple {donde}",
                        if op == Operacion::Recuperar {
                            "borrado "
                        } else {
                            ""
                        }
                    )
                    .into())
                }
                n => {
                    let nums: Vec<String> = candidatos
                        .iter()
                        .take(10)
                        .map(|r| r.numero.to_string())
                        .collect();
                    return Err(format!(
                        "{n} registros cumplen {donde} (RECNO {}{}); debe ser exactamente uno",
                        nums.join(", "),
                        if n > 10 { "…" } else { "" }
                    )
                    .into());
                }
            }
        }
        (None, None) => return Err("indicar --recno o --donde".into()),
    };

    let ejecucion = if aplicar.aplicar {
        Ejecucion::Aplicar
    } else {
        Ejecucion::Simular
    };
    let pares: Vec<(&str, Valor)> = campos
        .iter()
        .map(|(c, v)| (c.as_str(), v.clone()))
        .collect();
    let cambio = match op {
        Operacion::Cambiar => e.cambiar(numero, &pares, esperado.as_ref(), ejecucion)?,
        Operacion::Borrar => e.borrar(numero, esperado.as_ref(), ejecucion)?,
        Operacion::Recuperar => e.recuperar(numero, esperado.as_ref(), ejecucion)?,
    };
    let informe = cambio.informe(tabla, op.nombre(), aplicar.aplicar);
    println!("{}", serde_json::to_string_pretty(&informe)?);

    auditar(&informe, cambio.escrito, aplicar, ruta_config, e.audita())
}

/// Añade la línea de auditoría de una escritura hecha, o dice que no se
/// escribió nada.
fn auditar(
    informe: &Value,
    escrito: bool,
    aplicar: &Aplicar,
    ruta_config: Option<&Path>,
    de_la_fuente: Option<&Path>,
) -> Res<()> {
    if let (true, Some(ruta)) = (escrito, de_la_fuente) {
        // La fuente declara su auditoría y el escritor ya anotó.
        eprintln!("escrito; auditoría en {}", ruta.display());
    } else if escrito {
        let ruta = match &aplicar.auditoria {
            Some(r) => r.clone(),
            None => ruta_config
                .and_then(Path::parent)
                .map(|p| p.join("madriguera-auditoria.jsonl"))
                .unwrap_or_else(|| PathBuf::from("madriguera-auditoria.jsonl")),
        };
        Auditoria::nueva(&ruta).anotar(informe, None)?;
        eprintln!("escrito; auditoría en {}", ruta.display());
    } else if aplicar.aplicar {
        eprintln!("sin cambios: el registro ya tenía esos valores");
    } else {
        eprintln!("simulación: no se escribió nada (usar --aplicar)");
    }
    Ok(())
}

fn espera(aplicar: &Aplicar) -> Res<std::time::Duration> {
    std::time::Duration::try_from_secs_f64(aplicar.espera_bloqueo)
        .map_err(|_| "--espera-bloqueo debe ser un número de segundos >= 0".into())
}

fn agregar(
    tabla: &str,
    config: Option<&Configuracion>,
    ruta_config: Option<&Path>,
    poner: &[String],
    aplicar: &Aplicar,
) -> Res<()> {
    let mut e = abrir_escritura(tabla, config)?;
    e.esperar_bloqueos(espera(aplicar)?);
    if let Some(m) = e.bloqueo_altas() {
        return Err(format!("{tabla}: no se pueden añadir registros: {m}").into());
    }
    let mut campos: Vec<(String, Valor)> = Vec::new();
    for p in poner {
        let (c, v) = partir_asignacion(p)?;
        campos.push((c.to_string(), valor_para(e.tabla(), c, v)?));
    }
    let pares: Vec<(&str, Valor)> = campos
        .iter()
        .map(|(c, v)| (c.as_str(), v.clone()))
        .collect();
    let ejecucion = if aplicar.aplicar {
        Ejecucion::Aplicar
    } else {
        Ejecucion::Simular
    };
    let alta = e.agregar(&pares, ejecucion)?;
    let informe = alta.informe(tabla, aplicar.aplicar);
    println!("{}", serde_json::to_string_pretty(&informe)?);
    auditar(&informe, alta.escrito, aplicar, ruta_config, e.audita())
}

fn cargar_config(explicita: Option<&Path>) -> Res<Option<Configuracion>> {
    if let Some(ruta) = explicita {
        return Ok(Some(Configuracion::cargar(ruta)?));
    }
    if let Some(ruta) = std::env::var_os("MADRIGUERA_CONFIG") {
        return Ok(Some(Configuracion::cargar(ruta)?));
    }
    let local = Path::new("madriguera.toml");
    if local.is_file() {
        return Ok(Some(Configuracion::cargar(local)?));
    }
    Ok(None)
}

/// Una ruta existente o con aspecto de ruta se abre como archivo; si no, se
/// interpreta como `fuente.tabla`.
fn abrir(tabla: &str, config: Option<&Configuracion>, codepage: Option<Codepage>) -> Res<Tabla> {
    let ruta = Path::new(tabla);
    let parece_ruta = ruta.is_file()
        || tabla.contains(['/', '\\'])
        || tabla.to_ascii_lowercase().ends_with(".dbf");
    if parece_ruta {
        let mut opciones = OpcionesApertura::default();
        if let Some(cp) = codepage {
            opciones.codepage_por_omision = cp;
        }
        return Ok(Tabla::abrir_con(ruta, opciones)?);
    }
    let Some(cfg) = config else {
        return Err(format!(
            "{tabla:?} no es un archivo y no hay configuración de fuentes para resolverlo"
        )
        .into());
    };
    let (fuente, nombre) = tabla
        .split_once('.')
        .ok_or_else(|| format!("{tabla:?} no es una ruta ni un nombre fuente.tabla"))?;
    let fuente = cfg.fuente(fuente)?;
    let mut opciones = fuente.opciones();
    if let Some(cp) = codepage {
        opciones.codepage_por_omision = cp;
    }
    Ok(Tabla::abrir_con(fuente.ruta_tabla(nombre)?, opciones)?)
}

fn flags_campo(c: &Campo) -> String {
    let mut f = Vec::new();
    if c.es_sistema() {
        f.push("sistema".to_string());
    }
    if c.admite_nulo() {
        f.push("null".to_string());
    }
    if c.es_binario() {
        f.push("binario".to_string());
    }
    if c.es_autoinc() {
        f.push(format!(
            "autoinc(siguiente={}, paso={})",
            c.autoinc_siguiente, c.autoinc_paso
        ));
    }
    f.join(" ")
}

fn ruta_o_guion(p: &Option<PathBuf>) -> String {
    p.as_ref()
        .map_or("-".to_string(), |p| p.display().to_string())
}

fn imprimir_inspeccion(t: &Tabla) -> Res<()> {
    let c = t.cabecera();
    let d = t.diagnostico();
    let mut s = io::stdout().lock();
    writeln!(s, "tabla            {}", t.ruta().display())?;
    writeln!(
        s,
        "formato          {:?} (versión 0x{:02X})",
        c.formato, c.version
    )?;
    writeln!(
        s,
        "actualizada      {}",
        c.ultima_actualizacion
            .map_or("-".to_string(), |f| f.to_string())
    )?;
    let marca = if c.marca_codepage == 0 {
        "sin marca".to_string()
    } else {
        format!("marca 0x{:02X}", c.marca_codepage)
    };
    writeln!(s, "codepage         {} ({marca})", t.codepage())?;
    writeln!(
        s,
        "registros        {} físicos, {} según cabecera{}",
        d.registros_fisicos,
        d.registros_cabecera,
        if d.consistente() {
            ""
        } else {
            "  <- NO COINCIDEN"
        }
    )?;
    writeln!(
        s,
        "longitudes       cabecera {} bytes, registro {} bytes",
        c.longitud_cabecera, c.longitud_registro
    )?;
    writeln!(
        s,
        "final            {} bytes sobrantes{}",
        d.bytes_sobrantes,
        if d.termina_con_eof {
            " (marca 0x1A)"
        } else {
            ""
        }
    )?;
    writeln!(s, "memo             {}", ruta_o_guion(&d.ruta_memo))?;
    writeln!(
        s,
        "cdx              {}{}",
        ruta_o_guion(&d.ruta_cdx),
        if c.tiene_cdx() {
            " (flag de cabecera activo)"
        } else {
            ""
        }
    )?;
    writeln!(s, "dbc              {}", c.dbc.as_deref().unwrap_or("-"))?;
    writeln!(s)?;
    writeln!(
        s,
        "{:<12} {:>4} {:>5} {:>4} {:>6}  flags",
        "campo", "tipo", "long", "dec", "despl"
    )?;
    for campo in &c.campos {
        writeln!(
            s,
            "{:<12} {:>4} {:>5} {:>4} {:>6}  {}",
            campo.nombre,
            campo.tipo.letra(),
            campo.longitud,
            campo.decimales,
            campo.desplazamiento,
            flags_campo(campo)
        )?;
    }
    if !d.anomalias.is_empty() {
        writeln!(s)?;
        writeln!(s, "anomalías:")?;
        for a in &d.anomalias {
            writeln!(s, "  - {a}")?;
        }
    }
    Ok(())
}

fn inspeccion_json(t: &Tabla) -> Value {
    let c = t.cabecera();
    let d = t.diagnostico();
    json!({
        "tabla": t.ruta(),
        "formato": format!("{:?}", c.formato),
        "version": c.version,
        "ultima_actualizacion": c.ultima_actualizacion.map(|f| f.to_string()),
        "codepage": t.codepage().to_string(),
        "marca_codepage": c.marca_codepage,
        "registros_fisicos": d.registros_fisicos,
        "registros_cabecera": d.registros_cabecera,
        "consistente": d.consistente(),
        "longitud_cabecera": c.longitud_cabecera,
        "longitud_registro": c.longitud_registro,
        "bytes_sobrantes": d.bytes_sobrantes,
        "termina_con_eof": d.termina_con_eof,
        "flag_cdx": c.tiene_cdx(),
        "flag_memo": c.tiene_memo(),
        "flag_dbc": c.pertenece_a_dbc(),
        "memo": d.ruta_memo,
        "cdx": d.ruta_cdx,
        "dbc": c.dbc,
        "campos": c.campos.iter().map(|campo| json!({
            "nombre": campo.nombre,
            "tipo": campo.tipo.letra().to_string(),
            "longitud": campo.longitud,
            "decimales": campo.decimales,
            "desplazamiento": campo.desplazamiento,
            "sistema": campo.es_sistema(),
            "admite_nulo": campo.admite_nulo(),
            "binario": campo.es_binario(),
            "autoinc": campo.es_autoinc().then(|| json!({
                "siguiente": campo.autoinc_siguiente,
                "paso": campo.autoinc_paso,
            })),
        })).collect::<Vec<_>>(),
        "anomalias": d.anomalias,
    })
}

fn volcar(
    t: &Tabla,
    formato: FormatoSalida,
    limite: Option<u64>,
    desde: u32,
    sin_borrados: bool,
) -> Res<()> {
    let mut recorrido = t.recorrer().desde(desde);
    if sin_borrados {
        recorrido = recorrido.sin_borrados();
    }
    let recorrido = recorrido
        .take(limite.map_or(usize::MAX, |l| l as usize))
        .map(|r| r.map_err(Into::into));
    escribir_registros(t, recorrido, formato)
}

fn escribir_registros(
    t: &Tabla,
    registros: impl Iterator<Item = Res<Registro>>,
    formato: FormatoSalida,
) -> Res<()> {
    let salida = BufWriter::new(io::stdout().lock());
    let mut invalidos = 0u64;
    match formato {
        FormatoSalida::Jsonl => {
            let mut s = salida;
            for r in registros {
                let r = r?;
                let mut obj = Map::new();
                obj.insert("_recno".into(), r.numero.into());
                obj.insert("_deleted".into(), r.borrado.into());
                for (nombre, valor) in r.pares() {
                    if matches!(valor, Valor::Invalido { .. }) {
                        invalidos += 1;
                    }
                    obj.insert(nombre.to_string(), serde_json::to_value(valor)?);
                }
                serde_json::to_writer(&mut s, &obj)?;
                s.write_all(b"\n")?;
            }
            s.flush()?;
        }
        FormatoSalida::Csv => {
            let mut w = csv::Writer::from_writer(salida);
            let mut cabecera = vec!["_recno".to_string(), "_deleted".to_string()];
            cabecera.extend(t.esquema().campos().iter().map(|c| c.nombre.clone()));
            w.write_record(&cabecera)?;
            for r in registros {
                let r = r?;
                let mut fila = vec![r.numero.to_string(), r.borrado.to_string()];
                for v in &r.valores {
                    if matches!(v, Valor::Invalido { .. }) {
                        invalidos += 1;
                    }
                    fila.push(valor_csv(v));
                }
                w.write_record(&fila)?;
            }
            w.flush()?;
        }
    }
    if invalidos > 0 {
        eprintln!(
            "aviso: {invalidos} valores no se pudieron interpretar \
             (en CSV quedan vacíos; en JSON van como objeto \"invalido\")"
        );
    }
    Ok(())
}

fn nombre_tipo(tipo: Tipo) -> &'static str {
    match tipo {
        Tipo::Caracter => "C",
        Tipo::Numerico => "N",
        Tipo::Fecha => "D",
        Tipo::FechaHora => "T",
        Tipo::Logico => "L",
    }
}

fn abrir_indice(t: &Tabla) -> Res<madriguera::Indice> {
    Ok(t.indice()?
        .ok_or_else(|| format!("{} no tiene índice CDX estructural", t.ruta().display()))?)
}

fn listar_indices(t: &Tabla, json: bool) -> Res<()> {
    let indice = abrir_indice(t)?;
    if json {
        let tags: Vec<Value> = indice
            .tags()
            .iter()
            .map(|tag| {
                json!({
                    "nombre": tag.nombre(),
                    "expresion": tag.tag.expresion,
                    "filtro": tag.tag.filtro,
                    "longitud_clave": tag.tag.longitud_clave,
                    "tipo": tag.expresion.as_ref().ok().map(|e| nombre_tipo(e.tipo())),
                    "unico": tag.tag.es_unico(),
                    "descendente": tag.tag.descendente,
                    "utilizable": tag.uso_automatico().is_ok(),
                    "motivo": tag.uso_automatico().err(),
                })
            })
            .collect();
        let v = json!({ "cdx": indice.archivo().ruta(), "tags": tags });
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    let mut s = io::stdout().lock();
    writeln!(s, "cdx  {}", indice.archivo().ruta().display())?;
    writeln!(s)?;
    writeln!(
        s,
        "{:<10} {:>4} {:>5}  {:<12} {:<40} uso",
        "tag", "tipo", "clave", "opciones", "expresión"
    )?;
    for tag in indice.tags() {
        writeln!(s, "{}", linea_tag(tag))?;
    }
    Ok(())
}

fn linea_tag(tag: &TagIndice) -> String {
    let tipo = tag
        .expresion
        .as_ref()
        .map_or("?", |e| nombre_tipo(e.tipo()));
    let mut opciones = Vec::new();
    if tag.tag.es_unico() {
        opciones.push("UNIQUE");
    }
    if tag.tag.descendente {
        opciones.push("DESC");
    }
    if tag.tag.tiene_filtro() {
        opciones.push("FOR");
    }
    let mut expresion = tag.tag.expresion.clone();
    if let Some(f) = &tag.tag.filtro {
        expresion.push_str(&format!(" FOR {f}"));
    }
    let uso = match tag.uso_automatico() {
        Ok(()) => "sí".to_string(),
        Err(e) => format!("no: {e}"),
    };
    format!(
        "{:<10} {:>4} {:>5}  {:<12} {:<40} {uso}",
        tag.nombre(),
        tipo,
        tag.tag.longitud_clave,
        opciones.join(","),
        expresion
    )
}

fn validar_indice(t: &Tabla, solo: Option<&str>, detalle: usize) -> Res<()> {
    let indice = abrir_indice(t)?;
    let tags: Vec<&TagIndice> = match solo {
        Some(n) => vec![indice
            .tag(n)
            .ok_or_else(|| format!("no existe el tag {n}"))?],
        None => indice.tags().iter().collect(),
    };
    let mut s = io::stdout().lock();
    let mut fallidos = 0;
    let mut no_validables = 0;
    for tag in tags {
        let inicio = Instant::now();
        let informe = indice.validar(t, tag, detalle)?;
        let duracion = inicio.elapsed();
        if informe.no_validable.is_some() {
            no_validables += 1;
        } else if !informe.correcto() {
            fallidos += 1;
        }
        imprimir_informe(&mut s, tag, &informe, duracion)?;
    }
    if fallidos > 0 {
        return Err(format!("{fallidos} tags no coinciden con los datos").into());
    }
    if no_validables > 0 {
        writeln!(
            s,
            "{no_validables} tags no se pudieron validar (expresión no soportada)"
        )?;
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn imprimir_informe(
    s: &mut impl Write,
    tag: &TagIndice,
    i: &InformeValidacion,
    duracion: std::time::Duration,
) -> Res<()> {
    if let Some(motivo) = &i.no_validable {
        writeln!(s, "{:<10} NO VALIDABLE: {motivo}", tag.nombre())?;
        return Ok(());
    }
    let estado = if i.correcto() { "OK" } else { "FALLA" };
    writeln!(
        s,
        "{:<10} {estado:<6} {} entradas, {} correctas ({duracion:.2?})  [{}]",
        tag.nombre(),
        i.entradas,
        i.correctas,
        tag.tag.expresion
    )?;
    for (n, texto) in [
        (i.discrepancias, "con clave distinta a la calculada"),
        (i.fuera_de_orden, "fuera de orden"),
        (i.fuera_de_tabla, "apuntan a registros fuera de la tabla"),
        (i.registros_repetidos, "registros repetidos en el índice"),
        (i.claves_repetidas, "claves repetidas en un tag UNIQUE"),
        (i.registros_ausentes, "registros de la tabla sin entrada"),
    ] {
        if n > 0 {
            writeln!(s, "           {n} {texto}")?;
        }
    }
    for d in &i.detalle {
        let calculada = match &d.clave_calculada {
            Ok(k) => hex(k),
            Err(e) => format!("error: {e}"),
        };
        writeln!(
            s,
            "           registro {}: índice [{}] calculada [{}]",
            d.registro,
            hex(&d.clave_indice),
            calculada
        )?;
    }
    if !i.ejemplos_ausentes.is_empty() {
        writeln!(
            s,
            "           sin entrada, p. ej.: {:?}",
            i.ejemplos_ausentes
        )?;
    }
    if let Some(m) = &i.ausentes_no_comprobados {
        writeln!(s, "           registros sin entrada no comprobados: {m}")?;
    }
    Ok(())
}

fn valor_csv(v: &Valor) -> String {
    match v {
        Valor::Nulo | Valor::Vacio | Valor::Invalido { .. } => String::new(),
        Valor::Texto(t) => t.clone(),
        Valor::Numero(d) | Valor::Moneda(d) => d.normalize().to_string(),
        Valor::Entero(i) => i.to_string(),
        Valor::Doble(f) => f.to_string(),
        Valor::Logico(b) => b.to_string(),
        Valor::Fecha(f) => f.format("%Y-%m-%d").to_string(),
        Valor::FechaHora(f) => f.format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
        Valor::Binario(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
    }
}

fn config_obligatoria(config: Option<Configuracion>) -> Res<Configuracion> {
    config.ok_or_else(|| "no hay archivo de configuración (usar --config o madriguera.toml)".into())
}

fn relacion_json(r: &Relacion) -> Value {
    let extremo = |e: &madriguera::relaciones::Extremo| json!({ "fuente": e.fuente, "tabla": e.tabla, "clave": e.clave, "tag": e.tag });
    let mut v = json!({
        "nombre": r.nombre,
        "padre": extremo(&r.padre),
        "hija": extremo(&r.hija),
        "origen": r.origen.nombre(),
    });
    if let madriguera::relaciones::Origen::Dbc { riinfo } = &r.origen {
        v["riinfo"] = json!(riinfo);
    }
    v
}

fn mostrar_relaciones(rels: &[Relacion], json: bool) -> Res<()> {
    if json {
        let v: Vec<Value> = rels.iter().map(relacion_json).collect();
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(());
    }
    if rels.is_empty() {
        println!("sin relaciones");
    }
    for r in rels {
        println!(
            "{:<28} {:<10} {} → {}",
            r.nombre,
            r.origen.nombre(),
            r.padre,
            r.hija
        );
    }
    Ok(())
}

fn navegar(
    cfg: &Configuracion,
    tabla: &str,
    recno: u32,
    direccion: Direccion,
    relacion: Option<&str>,
    formato: FormatoSalida,
) -> Res<()> {
    let inicio = Instant::now();
    let grupos = cfg.relacionados(tabla, recno, direccion, relacion)?;
    if grupos.is_empty() {
        eprintln!("{tabla} no tiene relaciones en esa dirección");
    }
    for g in grupos {
        let t = cfg.abrir(&g.tabla)?;
        let total = g.busqueda.registros.len();
        escribir_registros(&t, g.busqueda.registros.into_iter().map(Ok), formato)?;
        let via = match &g.busqueda.via {
            Via::Indice { tag } => format!("índice (tag {tag})"),
            Via::Verificada { tag } => format!("índice verificado (tag {tag})"),
            Via::Recorrido { motivo } => format!("recorrido: {motivo}"),
        };
        eprintln!(
            "{}: {total} registros de {} con clave {} por {via}",
            g.relacion.nombre,
            g.tabla,
            texto_valor(&g.clave)
        );
    }
    eprintln!("en {:.2?}", inicio.elapsed());
    Ok(())
}

fn texto_valor(v: &Valor) -> String {
    match v {
        Valor::Texto(s) => format!("{s:?}"),
        otro => serde_json::to_string(otro).unwrap_or_else(|_| format!("{otro:?}")),
    }
}

fn validar_relaciones(cfg: &Configuracion, fuente: &str, relacion: Option<&str>) -> Res<()> {
    let mut fallos = 0;
    for c in cfg.comprobar_relaciones(fuente, relacion)? {
        let estado = if c.correcta() { "OK" } else { "FALLA" };
        println!(
            "{:<28} {estado:<6} {} hijos, {} sin padre, {} con la clave en blanco  [{} → {}]",
            c.relacion.nombre, c.hijos, c.sin_padre, c.sin_clave, c.relacion.padre, c.relacion.hija
        );
        if !c.correcta() {
            fallos += 1;
            let ejemplos: Vec<String> = c
                .ejemplos
                .iter()
                .map(|(n, k)| format!("{n} ({k:?})"))
                .collect();
            println!("{:<28} sin padre, p. ej.: {}", "", ejemplos.join(", "));
        }
    }
    if fallos > 0 {
        return Err(format!("{fallos} relaciones con hijos sin padre").into());
    }
    Ok(())
}

fn listar_fuentes(cfg: &Configuracion, con_tablas: bool) -> Res<()> {
    let mut s = io::stdout().lock();
    for f in cfg.fuentes() {
        let mut prueba = f
            .def
            .prueba_de
            .as_deref()
            .map(|p| format!(", pruebas de {p}"))
            .unwrap_or_default();
        for (t, ops) in &f.def.permisos {
            let ops: Vec<&str> = ops.iter().map(|o| o.nombre()).collect();
            prueba.push_str(&format!(", {t}: {}", ops.join("/")));
        }
        writeln!(
            s,
            "{}  {}  ({}{prueba})",
            f.nombre,
            f.carpeta().display(),
            f.def.modo.nombre()
        )?;
        if con_tablas {
            match f.tablas() {
                Ok(tablas) => {
                    for t in tablas {
                        writeln!(s, "    {}.{t}", f.nombre)?;
                    }
                }
                Err(e) => writeln!(s, "    (no se pudo listar: {e})")?,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definicion_de_la_linea_de_comandos() {
        Cli::command().debug_assert();
    }
}
