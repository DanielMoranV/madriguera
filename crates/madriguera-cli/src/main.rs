//! `madriguera`: inspeccionar y exportar tablas FoxPro desde la línea de comandos.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Instant;

use chrono::{NaiveDate, NaiveDateTime};
use clap::{Parser, Subcommand, ValueEnum};
use madriguera::dbf::{Campo, Registro, Tabla};
use madriguera::expr::{Expresion, Tipo};
use madriguera::indice::{InformeValidacion, TagIndice};
use madriguera::{
    Codepage, Configuracion, Criterio, ModoBusqueda, OpcionesApertura, Sobre, Valor, Via,
};
use rust_decimal::Decimal;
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
        /// UPPER(NOMBRE)).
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
    /// Lista las fuentes configuradas y, opcionalmente, sus tablas.
    Fuentes {
        #[arg(long)]
        tablas: bool,
    },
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
            let tipo = tipo_objetivo(&t, sobre)?;
            let criterio = if prefijo {
                Criterio::Prefijo(valor)
            } else if let Some(hasta) = hasta {
                let extremo = |v: &str| -> Res<Option<Valor>> {
                    if v.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(interpretar_valor(tipo, v)?))
                    }
                };
                Criterio::Rango {
                    desde: extremo(&valor)?,
                    hasta: extremo(&hasta)?,
                }
            } else {
                Criterio::Igual(interpretar_valor(tipo, &valor)?)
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

/// Tipo de la expresión sobre la que se busca.
fn tipo_objetivo(t: &Tabla, sobre: Sobre<'_>) -> Res<Tipo> {
    match sobre {
        Sobre::Campo(c) => Ok(Expresion::compilar(c, t.cabecera(), t.codepage())?.tipo()),
        Sobre::Tag(nombre) => {
            let indice = t.indice()?.ok_or("la tabla no tiene índice CDX")?;
            let tag = indice
                .tag(nombre)
                .ok_or_else(|| format!("no existe el tag {nombre}"))?;
            match &tag.expresion {
                Ok(e) => Ok(e.tipo()),
                Err(e) => {
                    Err(format!("la expresión del tag {nombre} no se puede evaluar: {e}").into())
                }
            }
        }
    }
}

fn interpretar_valor(tipo: Tipo, texto: &str) -> Res<Valor> {
    Ok(match tipo {
        Tipo::Caracter => Valor::Texto(texto.to_string()),
        Tipo::Numerico => Valor::Numero(
            Decimal::from_str(texto.trim()).map_err(|e| format!("número {texto:?}: {e}"))?,
        ),
        Tipo::Fecha => Valor::Fecha(
            NaiveDate::parse_from_str(texto.trim(), "%Y-%m-%d")
                .map_err(|e| format!("fecha {texto:?} (AAAA-MM-DD): {e}"))?,
        ),
        Tipo::FechaHora => Valor::FechaHora(
            NaiveDateTime::parse_from_str(texto.trim(), "%Y-%m-%dT%H:%M:%S")
                .map_err(|e| format!("fecha y hora {texto:?} (AAAA-MM-DDTHH:MM:SS): {e}"))?,
        ),
        Tipo::Logico => match texto.trim().to_ascii_uppercase().as_str() {
            "T" | "Y" | ".T." | "TRUE" | "S" => Valor::Logico(true),
            "F" | "N" | ".F." | "FALSE" => Valor::Logico(false),
            _ => return Err(format!("lógico {texto:?}: usar T o F").into()),
        },
    })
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
                    "utilizable": tag.utilizable().is_ok(),
                    "motivo": tag.utilizable().err(),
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
    let uso = match tag.utilizable() {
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

#[cfg(test)]
mod pruebas {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definicion_de_la_linea_de_comandos() {
        Cli::command().debug_assert();
    }
}
