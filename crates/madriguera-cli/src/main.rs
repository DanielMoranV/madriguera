//! `madriguera`: inspeccionar y exportar tablas FoxPro desde la línea de comandos.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use madriguera::dbf::{Campo, Tabla};
use madriguera::{Codepage, Configuracion, OpcionesApertura, Valor};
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
    /// Lista las fuentes configuradas y, opcionalmente, sus tablas.
    Fuentes {
        #[arg(long)]
        tablas: bool,
    },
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
        Comando::Fuentes { tablas } => {
            let Some(cfg) = config else {
                return Err(
                    "no hay archivo de configuración (usar --config o madriguera.toml)".into(),
                );
            };
            listar_fuentes(&cfg, tablas)?;
        }
    }
    Ok(())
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
    let recorrido = recorrido.take(limite.map_or(usize::MAX, |l| l as usize));
    let salida = BufWriter::new(io::stdout().lock());
    let mut invalidos = 0u64;
    match formato {
        FormatoSalida::Jsonl => {
            let mut s = salida;
            for r in recorrido {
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
            for r in recorrido {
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

fn listar_fuentes(cfg: &Configuracion, con_tablas: bool) -> Res<()> {
    let mut s = io::stdout().lock();
    for f in cfg.fuentes() {
        let prueba = f
            .def
            .prueba_de
            .as_deref()
            .map(|p| format!(", pruebas de {p}"))
            .unwrap_or_default();
        writeln!(
            s,
            "{}  {}  ({:?}{prueba})",
            f.nombre,
            f.carpeta().display(),
            f.def.modo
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
