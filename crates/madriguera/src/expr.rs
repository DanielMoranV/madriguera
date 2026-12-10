//! Parser y evaluador de expresiones Visual FoxPro.
//!
//! Cubre lo que aparece en expresiones de índice y filtros `FOR`: campos,
//! literales, concatenación, comparaciones, operadores lógicos y las funciones
//! habituales (`UPPER`, `STR`, `DTOS`, `PADL`, `BINTOC`, `IIF`...). Una función
//! no soportada hace que la expresión no compile; quien la usa recurre
//! entonces al recorrido completo.
//!
//! Evalúa sobre los **bytes crudos** del registro: un campo de caracteres es
//! su contenido exacto, con el relleno de espacios y en la codepage de la
//! tabla, que es lo que FoxPro guarda en la clave del índice.
//!
//! Como en FoxPro, los nombres de función se pueden abreviar a cuatro letras
//! (`ALLT()` es `ALLTRIM()`).

use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime};
use rust_decimal::prelude::*;
use rust_decimal::RoundingStrategy;

use crate::cdx::clave;
use crate::codepage::Codepage;
use crate::dbf::{Cabecera, Campo, TipoCampo, BANDERA_BORRADO};
use crate::error::{Error, Resultado};

/// Tipo de una expresión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tipo {
    Caracter,
    Numerico,
    Fecha,
    FechaHora,
    Logico,
}

impl Tipo {
    /// Byte con el que el índice rellena las claves de este tipo.
    pub fn relleno(self) -> u8 {
        match self {
            Tipo::Caracter => b' ',
            _ => 0,
        }
    }
}

/// Resultado de evaluar una expresión.
#[derive(Debug, Clone, PartialEq)]
pub enum V {
    C(Vec<u8>),
    N(Decimal),
    D(Option<NaiveDate>),
    T(Option<NaiveDateTime>),
    L(bool),
    Nulo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Upper,
    Lower,
    Alltrim,
    Ltrim,
    Rtrim,
    Padl,
    Padr,
    Left,
    Right,
    Substr,
    Str,
    Dtos,
    Ttoc,
    Ttod,
    Bintoc,
    Iif,
    Deleted,
    Empty,
    Isnull,
    Val,
    Len,
    Year,
    Month,
    Day,
    Chr,
    Space,
    Replicate,
    Int,
    Round,
    Abs,
}

const FUNCIONES: &[(&str, Func)] = &[
    ("UPPER", Func::Upper),
    ("LOWER", Func::Lower),
    ("ALLTRIM", Func::Alltrim),
    ("LTRIM", Func::Ltrim),
    ("RTRIM", Func::Rtrim),
    ("TRIM", Func::Rtrim),
    ("PADL", Func::Padl),
    ("PADR", Func::Padr),
    ("LEFT", Func::Left),
    ("RIGHT", Func::Right),
    ("SUBSTR", Func::Substr),
    ("STR", Func::Str),
    ("DTOS", Func::Dtos),
    ("TTOC", Func::Ttoc),
    ("TTOD", Func::Ttod),
    ("BINTOC", Func::Bintoc),
    ("IIF", Func::Iif),
    ("DELETED", Func::Deleted),
    ("EMPTY", Func::Empty),
    ("ISNULL", Func::Isnull),
    ("VAL", Func::Val),
    ("LEN", Func::Len),
    ("YEAR", Func::Year),
    ("MONTH", Func::Month),
    ("DAY", Func::Day),
    ("CHR", Func::Chr),
    ("SPACE", Func::Space),
    ("REPLICATE", Func::Replicate),
    ("INT", Func::Int),
    ("ROUND", Func::Round),
    ("ABS", Func::Abs),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpB {
    Mas,
    Menos,
    Por,
    Entre,
    Resto,
    Igual,
    IgualExacto,
    Distinto,
    Menor,
    Mayor,
    MenorIgual,
    MayorIgual,
    Y,
    O,
}

#[derive(Debug, Clone)]
enum Nodo {
    Campo(usize),
    Lit(V),
    Llamada(Func, Vec<Nodo>),
    Neg(Box<Nodo>),
    No(Box<Nodo>),
    Bin(OpB, Box<Nodo>, Box<Nodo>),
}

/// Expresión compilada contra la estructura de una tabla.
#[derive(Debug, Clone)]
pub struct Expresion {
    texto: String,
    raiz: Nodo,
    tipo: Tipo,
    codepage: Codepage,
    /// Si la expresión es exactamente un campo, su posición en la cabecera.
    campo_unico: Option<usize>,
}

/// Datos de un registro para evaluar.
pub struct Contexto<'a> {
    pub cabecera: &'a Cabecera,
    /// Bytes crudos del registro, incluido el byte de borrado.
    pub registro: &'a [u8],
}

impl Expresion {
    /// Compila `texto` contra la cabecera de una tabla. Los literales de texto
    /// se codifican con `codepage`.
    pub fn compilar(texto: &str, cabecera: &Cabecera, codepage: Codepage) -> Resultado<Self> {
        let error = |motivo: String| Error::ExpresionNoSoportada {
            expresion: texto.to_string(),
            motivo,
        };
        let tokens = lexico(texto).map_err(error)?;
        let mut p = Parser {
            tokens,
            pos: 0,
            cabecera,
            codepage,
        };
        let raiz = p.expresion().map_err(error)?;
        if p.pos != p.tokens.len() {
            return Err(error(format!("sobra texto en la posición {}", p.pos)));
        }
        let tipo = tipo_de(&raiz, cabecera).map_err(error)?;
        let campo_unico = match raiz {
            Nodo::Campo(i) => Some(i),
            _ => None,
        };
        Ok(Self {
            texto: texto.to_string(),
            raiz,
            tipo,
            codepage,
            campo_unico,
        })
    }

    pub fn texto(&self) -> &str {
        &self.texto
    }
    pub fn tipo(&self) -> Tipo {
        self.tipo
    }
    /// Si la expresión es solo un campo, ese campo.
    pub fn campo_unico<'c>(&self, cabecera: &'c Cabecera) -> Option<&'c Campo> {
        self.campo_unico.map(|i| &cabecera.campos[i])
    }

    /// Nombres de los campos que usa la expresión, sin repetir, en orden de
    /// aparición.
    pub fn campos_usados<'c>(&self, cabecera: &'c Cabecera) -> Vec<&'c str> {
        fn visitar(n: &Nodo, v: &mut Vec<usize>) {
            match n {
                Nodo::Campo(i) => {
                    if !v.contains(i) {
                        v.push(*i);
                    }
                }
                Nodo::Lit(_) => {}
                Nodo::Llamada(_, args) => args.iter().for_each(|a| visitar(a, v)),
                Nodo::Neg(x) | Nodo::No(x) => visitar(x, v),
                Nodo::Bin(_, a, b) => {
                    visitar(a, v);
                    visitar(b, v);
                }
            }
        }
        let mut v = Vec::new();
        visitar(&self.raiz, &mut v);
        v.into_iter()
            .filter_map(|i| cabecera.campos.get(i).map(|c| c.nombre.as_str()))
            .collect()
    }

    pub fn evaluar(&self, ctx: &Contexto<'_>) -> Result<V, String> {
        evaluar(&self.raiz, ctx, self.codepage)
    }

    /// Evalúa como condición (`FOR`).
    pub fn cumple(&self, ctx: &Contexto<'_>) -> Result<bool, String> {
        match self.evaluar(ctx)? {
            V::L(b) => Ok(b),
            otro => Err(format!("la condición no es lógica: {otro:?}")),
        }
    }

    /// Clave de índice de longitud `longitud` para el registro. `nulos`: el
    /// tag admite NULL (ver [`clave_de_valor`]).
    pub fn clave(
        &self,
        ctx: &Contexto<'_>,
        longitud: usize,
        nulos: bool,
    ) -> Result<Vec<u8>, String> {
        clave_de_valor(&self.evaluar(ctx)?, longitud, nulos)
    }
}

/// Convierte un valor evaluado en bytes de clave de índice.
///
/// En un tag que admite NULL (opción 0x02, sobre un campo NULL), VFP antepone
/// un byte: `0x80` y la clave normal, o todo ceros si el valor es NULL.
pub fn clave_de_valor(v: &V, longitud: usize, nulos: bool) -> Result<Vec<u8>, String> {
    if nulos {
        if matches!(v, V::Nulo) {
            return Ok(vec![0; longitud]);
        }
        let resto = longitud
            .checked_sub(1)
            .ok_or("tag con NULL sin espacio para la marca")?;
        let mut k = vec![0x80];
        k.extend(clave_de_valor(v, resto, false)?);
        return Ok(k);
    }
    let mut k = match v {
        V::C(b) => b.clone(),
        // Un tag numérico con clave de 4 bytes es de un campo entero (I): VFP
        // guarda el i32 con el bit de signo invertido, en big-endian.
        V::N(d) if longitud == 4 => {
            let i = d
                .to_i32()
                .filter(|i| Decimal::from(*i) == *d)
                .ok_or("clave entera fuera de rango o con decimales")?;
            ((i as u32) ^ 0x8000_0000).to_be_bytes().to_vec()
        }
        V::N(d) => clave::doble_ordenable(d.to_f64().ok_or("número fuera de rango")?).to_vec(),
        V::D(f) => clave::clave_fecha(*f).to_vec(),
        V::T(f) => clave::clave_fecha_hora(*f).to_vec(),
        V::L(b) => vec![if *b { b'T' } else { b'F' }],
        V::Nulo => return Err("clave NULL en un tag que no admite NULL".into()),
    };
    let relleno = if matches!(v, V::C(_)) { b' ' } else { 0 };
    k.resize(longitud, relleno);
    Ok(k)
}

// ------------------------------------------------------------------ léxico

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Id(String),
    Num(Decimal),
    Cad(String),
    Fecha(Option<NaiveDate>),
    Op(&'static str),
    AbreP,
    CierraP,
    Coma,
}

fn lexico(t: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = t.chars().collect();
    let mut i = 0;
    let mut v = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        // Palabras con punto: .AND. .OR. .NOT. .T. .F. .Y. .N.
        if ch == '.' && i + 1 < c.len() && c[i + 1].is_ascii_alphabetic() {
            let mut j = i + 1;
            while j < c.len() && c[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j < c.len() && c[j] == '.' {
                let palabra: String = c[i + 1..j].iter().collect::<String>().to_uppercase();
                let tok = match palabra.as_str() {
                    "AND" => Tok::Op("AND"),
                    "OR" => Tok::Op("OR"),
                    "NOT" => Tok::Op("NOT"),
                    "T" | "Y" => Tok::Id(".T.".into()),
                    "F" | "N" => Tok::Id(".F.".into()),
                    _ => return Err(format!("operador desconocido .{palabra}.")),
                };
                v.push(tok);
                i = j + 1;
                continue;
            }
        }
        if ch.is_ascii_digit() || (ch == '.' && i + 1 < c.len() && c[i + 1].is_ascii_digit()) {
            let mut j = i;
            while j < c.len() && (c[j].is_ascii_digit() || c[j] == '.') {
                j += 1;
            }
            let s: String = c[i..j].iter().collect();
            let d = Decimal::from_str(&s).map_err(|_| format!("número inválido {s}"))?;
            v.push(Tok::Num(d));
            i = j;
            continue;
        }
        if ch.is_alphabetic() || ch == '_' {
            let mut j = i;
            while j < c.len() && (c[j].is_alphanumeric() || c[j] == '_') {
                j += 1;
            }
            // alias.campo o alias->campo: se descarta el alias.
            let mut nombre: String = c[i..j].iter().collect();
            let sig_flecha = j + 1 < c.len() && c[j] == '-' && c[j + 1] == '>';
            let sig_punto =
                j < c.len() && c[j] == '.' && j + 1 < c.len() && c[j + 1].is_alphabetic();
            if sig_flecha || sig_punto {
                let mut k = j + if sig_flecha { 2 } else { 1 };
                let ini = k;
                while k < c.len() && (c[k].is_alphanumeric() || c[k] == '_') {
                    k += 1;
                }
                // `.AND.` tras un identificador no es un alias.
                let es_operador = sig_punto && k < c.len() && c[k] == '.';
                if !es_operador {
                    nombre = c[ini..k].iter().collect();
                    j = k;
                }
            }
            // AND, OR y NOT sin puntos también son operadores en VFP.
            let nombre = nombre.to_uppercase();
            v.push(match nombre.as_str() {
                "AND" => Tok::Op("AND"),
                "OR" => Tok::Op("OR"),
                "NOT" => Tok::Op("NOT"),
                _ => Tok::Id(nombre),
            });
            i = j;
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '[' {
            let fin = if ch == '[' { ']' } else { ch };
            let mut j = i + 1;
            while j < c.len() && c[j] != fin {
                j += 1;
            }
            if j >= c.len() {
                return Err("cadena sin cerrar".into());
            }
            v.push(Tok::Cad(c[i + 1..j].iter().collect()));
            i = j + 1;
            continue;
        }
        if ch == '{' {
            let mut j = i + 1;
            while j < c.len() && c[j] != '}' {
                j += 1;
            }
            if j >= c.len() {
                return Err("fecha sin cerrar".into());
            }
            let s: String = c[i + 1..j].iter().collect();
            let s = s.trim().trim_start_matches('^').trim();
            let f = if s.is_empty() || s == "/" || s == "//" {
                None
            } else {
                Some(
                    NaiveDate::parse_from_str(s, "%Y-%m-%d")
                        .or_else(|_| NaiveDate::parse_from_str(s, "%Y/%m/%d"))
                        .map_err(|_| format!("fecha literal no soportada {{{s}}}"))?,
                )
            };
            v.push(Tok::Fecha(f));
            i = j + 1;
            continue;
        }
        let dos: String = c[i..(i + 2).min(c.len())].iter().collect();
        let op2 = match dos.as_str() {
            "==" => Some("=="),
            "!=" | "<>" => Some("<>"),
            "<=" => Some("<="),
            ">=" => Some(">="),
            _ => None,
        };
        if let Some(op) = op2 {
            v.push(Tok::Op(op));
            i += 2;
            continue;
        }
        let tok = match ch {
            '(' => Tok::AbreP,
            ')' => Tok::CierraP,
            ',' => Tok::Coma,
            '+' => Tok::Op("+"),
            '-' => Tok::Op("-"),
            '*' => Tok::Op("*"),
            '/' => Tok::Op("/"),
            '%' => Tok::Op("%"),
            '=' => Tok::Op("="),
            '#' => Tok::Op("<>"),
            '<' => Tok::Op("<"),
            '>' => Tok::Op(">"),
            '!' => Tok::Op("NOT"),
            otro => return Err(format!("carácter inesperado {otro:?}")),
        };
        v.push(tok);
        i += 1;
    }
    Ok(v)
}

// ------------------------------------------------------------------ sintaxis

struct Parser<'a> {
    tokens: Vec<Tok>,
    pos: usize,
    cabecera: &'a Cabecera,
    codepage: Codepage,
}

impl Parser<'_> {
    fn ver(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }
    fn es_op(&self, op: &str) -> bool {
        matches!(self.ver(), Some(Tok::Op(o)) if *o == op)
    }

    fn expresion(&mut self) -> Result<Nodo, String> {
        self.o()
    }

    fn o(&mut self) -> Result<Nodo, String> {
        let mut a = self.y()?;
        while self.es_op("OR") {
            self.pos += 1;
            let b = self.y()?;
            a = Nodo::Bin(OpB::O, Box::new(a), Box::new(b));
        }
        Ok(a)
    }

    fn y(&mut self) -> Result<Nodo, String> {
        let mut a = self.no()?;
        while self.es_op("AND") {
            self.pos += 1;
            let b = self.no()?;
            a = Nodo::Bin(OpB::Y, Box::new(a), Box::new(b));
        }
        Ok(a)
    }

    fn no(&mut self) -> Result<Nodo, String> {
        if self.es_op("NOT") {
            self.pos += 1;
            return Ok(Nodo::No(Box::new(self.no()?)));
        }
        self.comparacion()
    }

    fn comparacion(&mut self) -> Result<Nodo, String> {
        let a = self.suma()?;
        let op = match self.ver() {
            Some(Tok::Op("=")) => OpB::Igual,
            Some(Tok::Op("==")) => OpB::IgualExacto,
            Some(Tok::Op("<>")) => OpB::Distinto,
            Some(Tok::Op("<")) => OpB::Menor,
            Some(Tok::Op(">")) => OpB::Mayor,
            Some(Tok::Op("<=")) => OpB::MenorIgual,
            Some(Tok::Op(">=")) => OpB::MayorIgual,
            _ => return Ok(a),
        };
        self.pos += 1;
        let b = self.suma()?;
        Ok(Nodo::Bin(op, Box::new(a), Box::new(b)))
    }

    fn suma(&mut self) -> Result<Nodo, String> {
        let mut a = self.producto()?;
        loop {
            let op = if self.es_op("+") {
                OpB::Mas
            } else if self.es_op("-") {
                OpB::Menos
            } else {
                return Ok(a);
            };
            self.pos += 1;
            let b = self.producto()?;
            a = Nodo::Bin(op, Box::new(a), Box::new(b));
        }
    }

    fn producto(&mut self) -> Result<Nodo, String> {
        let mut a = self.unario()?;
        loop {
            let op = if self.es_op("*") {
                OpB::Por
            } else if self.es_op("/") {
                OpB::Entre
            } else if self.es_op("%") {
                OpB::Resto
            } else {
                return Ok(a);
            };
            self.pos += 1;
            let b = self.unario()?;
            a = Nodo::Bin(op, Box::new(a), Box::new(b));
        }
    }

    fn unario(&mut self) -> Result<Nodo, String> {
        if self.es_op("-") {
            self.pos += 1;
            return Ok(Nodo::Neg(Box::new(self.unario()?)));
        }
        if self.es_op("+") {
            self.pos += 1;
            return self.unario();
        }
        self.primario()
    }

    fn primario(&mut self) -> Result<Nodo, String> {
        let tok = self.ver().cloned().ok_or("expresión incompleta")?;
        self.pos += 1;
        match tok {
            Tok::Num(d) => Ok(Nodo::Lit(V::N(d))),
            Tok::Cad(s) => {
                let b = self
                    .codepage
                    .codificar(&s)
                    .ok_or_else(|| format!("el literal {s:?} no existe en {}", self.codepage))?;
                Ok(Nodo::Lit(V::C(b)))
            }
            Tok::Fecha(f) => Ok(Nodo::Lit(V::D(f))),
            Tok::AbreP => {
                let e = self.expresion()?;
                if self.ver() != Some(&Tok::CierraP) {
                    return Err("falta ')'".into());
                }
                self.pos += 1;
                Ok(e)
            }
            Tok::Id(nombre) if nombre == ".T." => Ok(Nodo::Lit(V::L(true))),
            Tok::Id(nombre) if nombre == ".F." => Ok(Nodo::Lit(V::L(false))),
            Tok::Id(nombre) => {
                if self.ver() == Some(&Tok::AbreP) {
                    self.pos += 1;
                    let f = buscar_funcion(&nombre)
                        .ok_or_else(|| format!("función no soportada {nombre}()"))?;
                    let mut args = Vec::new();
                    if self.ver() != Some(&Tok::CierraP) {
                        loop {
                            args.push(self.expresion()?);
                            match self.ver() {
                                Some(Tok::Coma) => self.pos += 1,
                                Some(Tok::CierraP) => break,
                                _ => return Err(format!("se esperaba ',' o ')' en {nombre}()")),
                            }
                        }
                    }
                    self.pos += 1;
                    return Ok(Nodo::Llamada(f, args));
                }
                let i = self
                    .cabecera
                    .campos
                    .iter()
                    .position(|c| c.nombre == nombre && !c.es_sistema())
                    .ok_or_else(|| format!("campo desconocido {nombre}"))?;
                Ok(Nodo::Campo(i))
            }
            otro => Err(format!("token inesperado {otro:?}")),
        }
    }
}

fn buscar_funcion(nombre: &str) -> Option<Func> {
    if let Some((_, f)) = FUNCIONES.iter().find(|(n, _)| *n == nombre) {
        return Some(*f);
    }
    if nombre.len() >= 4 {
        let mut candidatas = FUNCIONES
            .iter()
            .filter(|(n, _)| n.starts_with(nombre) && *n != "TRIM");
        if let (Some((_, f)), None) = (candidatas.next(), candidatas.next()) {
            return Some(*f);
        }
    }
    None
}

// ------------------------------------------------------------------ tipos

fn tipo_campo(c: &Campo) -> Result<Tipo, String> {
    Ok(match c.tipo {
        TipoCampo::Caracter => Tipo::Caracter,
        TipoCampo::Numerico
        | TipoCampo::Flotante
        | TipoCampo::Entero
        | TipoCampo::Doble
        | TipoCampo::Moneda => Tipo::Numerico,
        TipoCampo::Fecha => Tipo::Fecha,
        TipoCampo::FechaHora => Tipo::FechaHora,
        TipoCampo::Logico => Tipo::Logico,
        otro => {
            return Err(format!(
                "el campo {} es de tipo {} y no se puede usar en expresiones",
                c.nombre,
                otro.letra()
            ))
        }
    })
}

fn tipo_de(n: &Nodo, cab: &Cabecera) -> Result<Tipo, String> {
    use Tipo::*;
    Ok(match n {
        Nodo::Campo(i) => tipo_campo(&cab.campos[*i])?,
        Nodo::Lit(v) => match v {
            V::C(_) => Caracter,
            V::N(_) => Numerico,
            V::D(_) => Fecha,
            V::T(_) => FechaHora,
            V::L(_) | V::Nulo => Logico,
        },
        Nodo::Neg(a) => {
            if tipo_de(a, cab)? != Numerico {
                return Err("'-' unario sobre algo que no es número".into());
            }
            Numerico
        }
        Nodo::No(a) => {
            if tipo_de(a, cab)? != Logico {
                return Err("NOT sobre algo que no es lógico".into());
            }
            Logico
        }
        Nodo::Bin(op, a, b) => {
            let (ta, tb) = (tipo_de(a, cab)?, tipo_de(b, cab)?);
            match op {
                OpB::Y | OpB::O => {
                    if ta != Logico || tb != Logico {
                        return Err("AND/OR sobre valores no lógicos".into());
                    }
                    Logico
                }
                OpB::Igual
                | OpB::IgualExacto
                | OpB::Distinto
                | OpB::Menor
                | OpB::Mayor
                | OpB::MenorIgual
                | OpB::MayorIgual => {
                    if ta != tb {
                        return Err(format!("comparación entre {ta:?} y {tb:?}"));
                    }
                    Logico
                }
                OpB::Mas | OpB::Menos => match (ta, tb) {
                    (Caracter, Caracter) => Caracter,
                    (Numerico, Numerico) => Numerico,
                    (Fecha, Numerico) => Fecha,
                    (Fecha, Fecha) if *op == OpB::Menos => Numerico,
                    _ => return Err(format!("{op:?} entre {ta:?} y {tb:?}")),
                },
                OpB::Por | OpB::Entre | OpB::Resto => {
                    if ta != Numerico || tb != Numerico {
                        return Err("operación aritmética sobre no números".into());
                    }
                    Numerico
                }
            }
        }
        Nodo::Llamada(f, args) => {
            let tipos: Vec<Tipo> = args
                .iter()
                .map(|a| tipo_de(a, cab))
                .collect::<Result<_, _>>()?;
            let aridad = |min: usize, max: usize| -> Result<(), String> {
                if tipos.len() < min || tipos.len() > max {
                    Err(format!("{f:?}() con {} argumentos", tipos.len()))
                } else {
                    Ok(())
                }
            };
            let exigir = |i: usize, t: Tipo| -> Result<(), String> {
                if tipos.get(i) != Some(&t) {
                    Err(format!("{f:?}(): el argumento {} debe ser {t:?}", i + 1))
                } else {
                    Ok(())
                }
            };
            use Func::*;
            match f {
                Upper | Lower | Alltrim | Ltrim | Rtrim => {
                    aridad(1, 1)?;
                    exigir(0, Caracter)?;
                    Caracter
                }
                Padl | Padr => {
                    aridad(2, 3)?;
                    exigir(0, Caracter)?;
                    exigir(1, Numerico)?;
                    if tipos.len() == 3 {
                        exigir(2, Caracter)?;
                    }
                    Caracter
                }
                Left | Right => {
                    aridad(2, 2)?;
                    exigir(0, Caracter)?;
                    exigir(1, Numerico)?;
                    Caracter
                }
                Substr => {
                    aridad(2, 3)?;
                    exigir(0, Caracter)?;
                    exigir(1, Numerico)?;
                    if tipos.len() == 3 {
                        exigir(2, Numerico)?;
                    }
                    Caracter
                }
                Str => {
                    aridad(1, 3)?;
                    for i in 0..tipos.len() {
                        exigir(i, Numerico)?;
                    }
                    Caracter
                }
                Dtos => {
                    aridad(1, 1)?;
                    if tipos[0] != Fecha && tipos[0] != FechaHora {
                        return Err("DTOS() requiere una fecha".into());
                    }
                    Caracter
                }
                Ttoc => {
                    aridad(2, 2)?;
                    exigir(0, FechaHora)?;
                    exigir(1, Numerico)?;
                    Caracter
                }
                Ttod => {
                    aridad(1, 1)?;
                    exigir(0, FechaHora)?;
                    Fecha
                }
                Bintoc => {
                    aridad(1, 2)?;
                    exigir(0, Numerico)?;
                    if tipos.len() == 2 {
                        exigir(1, Numerico)?;
                    }
                    Caracter
                }
                Iif => {
                    aridad(3, 3)?;
                    exigir(0, Logico)?;
                    if tipos[1] != tipos[2] {
                        return Err("IIF() con ramas de distinto tipo".into());
                    }
                    tipos[1]
                }
                Deleted => {
                    aridad(0, 0)?;
                    Logico
                }
                Empty | Isnull => {
                    aridad(1, 1)?;
                    Logico
                }
                Val | Len => {
                    aridad(1, 1)?;
                    exigir(0, Caracter)?;
                    Numerico
                }
                Year | Month | Day => {
                    aridad(1, 1)?;
                    if tipos[0] != Fecha && tipos[0] != FechaHora {
                        return Err(format!("{f:?}() requiere una fecha"));
                    }
                    Numerico
                }
                Chr | Space => {
                    aridad(1, 1)?;
                    exigir(0, Numerico)?;
                    Caracter
                }
                Replicate => {
                    aridad(2, 2)?;
                    exigir(0, Caracter)?;
                    exigir(1, Numerico)?;
                    Caracter
                }
                Int | Abs => {
                    aridad(1, 1)?;
                    exigir(0, Numerico)?;
                    Numerico
                }
                Round => {
                    aridad(2, 2)?;
                    exigir(0, Numerico)?;
                    exigir(1, Numerico)?;
                    Numerico
                }
            }
        }
    })
}

// ------------------------------------------------------------------ evaluación

fn valor_campo(c: &Campo, ctx: &Contexto<'_>) -> Result<V, String> {
    let r = ctx.registro;
    let fin = c.desplazamiento + c.longitud;
    let b = r
        .get(c.desplazamiento..fin)
        .ok_or("el campo sobrepasa el registro")?;
    if let (Some(bit), Some(i)) = (c.bit_nulo, ctx.cabecera.indice_nullflags) {
        let nf = &ctx.cabecera.campos[i];
        if let Some(flags) = r.get(nf.desplazamiento..nf.desplazamiento + nf.longitud) {
            if flags
                .get(bit / 8)
                .is_some_and(|x| x & (1 << (bit % 8)) != 0)
            {
                return Ok(V::Nulo);
            }
        }
    }
    let texto = || {
        String::from_utf8_lossy(b)
            .trim_matches([' ', '\0'])
            .to_string()
    };
    Ok(match c.tipo {
        TipoCampo::Caracter => V::C(b.to_vec()),
        TipoCampo::Numerico | TipoCampo::Flotante => {
            let t = texto();
            if t.is_empty() {
                V::N(Decimal::ZERO)
            } else {
                V::N(
                    Decimal::from_str(&t.replace(',', "."))
                        .map_err(|_| format!("número inválido en {}", c.nombre))?,
                )
            }
        }
        TipoCampo::Entero => V::N(Decimal::from(i32::from_le_bytes(
            b.try_into().map_err(|_| "entero de longitud inválida")?,
        ))),
        TipoCampo::Doble => {
            let f = f64::from_le_bytes(b.try_into().map_err(|_| "doble de longitud inválida")?);
            V::N(Decimal::from_f64(f).ok_or("doble no representable")?)
        }
        TipoCampo::Moneda => V::N(Decimal::new(
            i64::from_le_bytes(b.try_into().map_err(|_| "moneda de longitud inválida")?),
            4,
        )),
        TipoCampo::Fecha => {
            let t = texto();
            if t.is_empty() || t.chars().all(|x| x == '0') {
                V::D(None)
            } else {
                V::D(Some(
                    NaiveDate::parse_from_str(&t, "%Y%m%d")
                        .map_err(|_| format!("fecha inválida en {}", c.nombre))?,
                ))
            }
        }
        TipoCampo::FechaHora => {
            let j = i32::from_le_bytes(b[0..4].try_into().map_err(|_| "fecha-hora corta")?) as i64;
            let ms = i32::from_le_bytes(b[4..8].try_into().map_err(|_| "fecha-hora corta")?) as i64;
            if j == 0 {
                V::T(None)
            } else {
                let f = NaiveDate::from_num_days_from_ce_opt((j - 1_721_425) as i32)
                    .ok_or("día juliano inválido")?;
                let h = NaiveTime::from_num_seconds_from_midnight_opt(
                    (ms / 1000) as u32,
                    ((ms % 1000) * 1_000_000) as u32,
                )
                .ok_or("hora inválida")?;
                V::T(Some(f.and_time(h)))
            }
        }
        TipoCampo::Logico => V::L(matches!(b.first(), Some(b'T' | b't' | b'Y' | b'y'))),
        otro => return Err(format!("tipo {} no evaluable", otro.letra())),
    })
}

fn num(v: V) -> Result<Decimal, String> {
    match v {
        V::N(d) => Ok(d),
        otro => Err(format!("se esperaba un número: {otro:?}")),
    }
}
fn cad(v: V) -> Result<Vec<u8>, String> {
    match v {
        V::C(b) => Ok(b),
        otro => Err(format!("se esperaba texto: {otro:?}")),
    }
}
fn entero(v: V) -> Result<i64, String> {
    num(v)?
        .trunc()
        .to_i64()
        .ok_or_else(|| "entero fuera de rango".into())
}
fn cantidad(v: V) -> Result<usize, String> {
    Ok(entero(v)?.max(0) as usize)
}

fn evaluar(n: &Nodo, ctx: &Contexto<'_>, cp: Codepage) -> Result<V, String> {
    let ev = |n: &Nodo| evaluar(n, ctx, cp);
    Ok(match n {
        Nodo::Campo(i) => valor_campo(&ctx.cabecera.campos[*i], ctx)?,
        Nodo::Lit(v) => v.clone(),
        Nodo::Neg(a) => V::N(-num(ev(a)?)?),
        Nodo::No(a) => match ev(a)? {
            V::L(b) => V::L(!b),
            otro => return Err(format!("NOT sobre {otro:?}")),
        },
        Nodo::Bin(op, a, b) => {
            let (x, y) = (ev(a)?, ev(b)?);
            binario(*op, x, y)?
        }
        Nodo::Llamada(f, args) => {
            let mut vals = Vec::with_capacity(args.len());
            // IIF evalúa solo la rama elegida.
            if *f == Func::Iif {
                let cond = matches!(ev(&args[0])?, V::L(true));
                return ev(&args[if cond { 1 } else { 2 }]);
            }
            for a in args {
                vals.push(ev(a)?);
            }
            llamada(*f, vals, ctx, cp)?
        }
    })
}

fn rellenar(b: &[u8], n: usize) -> Vec<u8> {
    let mut v = b.to_vec();
    v.resize(n, b' ');
    v
}

fn comparar(x: &V, y: &V) -> Result<std::cmp::Ordering, String> {
    Ok(match (x, y) {
        (V::C(a), V::C(b)) => {
            let n = a.len().max(b.len());
            rellenar(a, n).cmp(&rellenar(b, n))
        }
        (V::N(a), V::N(b)) => a.cmp(b),
        (V::D(a), V::D(b)) => a.cmp(b),
        (V::T(a), V::T(b)) => a.cmp(b),
        (V::L(a), V::L(b)) => a.cmp(b),
        _ => return Err(format!("no se pueden comparar {x:?} y {y:?}")),
    })
}

fn binario(op: OpB, x: V, y: V) -> Result<V, String> {
    use std::cmp::Ordering::*;
    if matches!(x, V::Nulo) || matches!(y, V::Nulo) {
        return Ok(V::Nulo);
    }
    Ok(match op {
        OpB::Y => V::L(matches!(x, V::L(true)) && matches!(y, V::L(true))),
        OpB::O => V::L(matches!(x, V::L(true)) || matches!(y, V::L(true))),
        OpB::IgualExacto => V::L(match (&x, &y) {
            (V::C(a), V::C(b)) => a == b,
            _ => comparar(&x, &y)? == Equal,
        }),
        OpB::Igual => V::L(match (&x, &y) {
            // SET EXACT OFF: se compara hasta la longitud del operando derecho.
            (V::C(a), V::C(b)) => {
                if b.len() <= a.len() {
                    a[..b.len()] == b[..]
                } else {
                    rellenar(a, b.len()) == *b
                }
            }
            _ => comparar(&x, &y)? == Equal,
        }),
        // `<>` es la negación de `=`, también con SET EXACT OFF.
        OpB::Distinto => match binario(OpB::Igual, x, y)? {
            V::L(b) => V::L(!b),
            otro => otro,
        },
        OpB::Menor => V::L(comparar(&x, &y)? == Less),
        OpB::Mayor => V::L(comparar(&x, &y)? == Greater),
        OpB::MenorIgual => V::L(comparar(&x, &y)? != Greater),
        OpB::MayorIgual => V::L(comparar(&x, &y)? != Less),
        OpB::Mas => match (x, y) {
            (V::C(mut a), V::C(b)) => {
                a.extend_from_slice(&b);
                V::C(a)
            }
            (V::N(a), V::N(b)) => V::N(a + b),
            (V::D(Some(f)), V::N(d)) => V::D(Some(
                f + chrono::Duration::days(d.trunc().to_i64().unwrap_or(0)),
            )),
            (V::D(None), V::N(_)) => V::D(None),
            (a, b) => return Err(format!("no se puede sumar {a:?} y {b:?}")),
        },
        OpB::Menos => match (x, y) {
            // "a" - "b": los espacios finales de a pasan al final del resultado.
            (V::C(a), V::C(b)) => {
                let fin = a.iter().rposition(|&c| c != b' ').map_or(0, |p| p + 1);
                let mut r = a[..fin].to_vec();
                r.extend_from_slice(&b);
                r.resize(a.len() + b.len(), b' ');
                V::C(r)
            }
            (V::N(a), V::N(b)) => V::N(a - b),
            (V::D(Some(f)), V::N(d)) => V::D(Some(
                f - chrono::Duration::days(d.trunc().to_i64().unwrap_or(0)),
            )),
            (V::D(Some(a)), V::D(Some(b))) => V::N(Decimal::from((a - b).num_days())),
            (a, b) => return Err(format!("no se puede restar {a:?} y {b:?}")),
        },
        OpB::Por => V::N(num(x)? * num(y)?),
        OpB::Entre => {
            let d = num(y)?;
            if d.is_zero() {
                return Err("división por cero".into());
            }
            V::N(num(x)? / d)
        }
        OpB::Resto => {
            let d = num(y)?;
            if d.is_zero() {
                return Err("división por cero".into());
            }
            V::N(num(x)? % d)
        }
    })
}

/// `STR(n, largo, decimales)` como FoxPro: redondeo «hacia fuera» en la
/// mitad, alineado a la derecha; si no cabe, se quitan decimales y, si aun así
/// no cabe, asteriscos.
pub fn str_vfp(n: Decimal, largo: usize, decimales: u32) -> Vec<u8> {
    let mut dec = decimales;
    loop {
        let mut r = n.round_dp_with_strategy(dec, RoundingStrategy::MidpointAwayFromZero);
        r.rescale(dec);
        if r.is_zero() {
            r.set_sign_positive(true);
        }
        let s = r.to_string();
        if s.len() <= largo {
            let mut v = vec![b' '; largo - s.len()];
            v.extend_from_slice(s.as_bytes());
            return v;
        }
        if dec == 0 {
            return vec![b'*'; largo];
        }
        dec -= 1;
    }
}

fn fecha_texto(f: Option<NaiveDate>) -> Vec<u8> {
    match f {
        Some(f) => format!("{:04}{:02}{:02}", f.year(), f.month(), f.day()).into_bytes(),
        None => vec![b' '; 8],
    }
}

fn tomar(a: &mut [V], i: usize) -> V {
    std::mem::replace(&mut a[i], V::Nulo)
}

fn llamada(f: Func, mut a: Vec<V>, ctx: &Contexto<'_>, cp: Codepage) -> Result<V, String> {
    use Func::*;
    if f != Isnull && f != Empty && a.iter().any(|v| matches!(v, V::Nulo)) {
        return Ok(V::Nulo);
    }
    let recortar_izq =
        |b: &[u8]| b[b.iter().position(|&c| c != b' ').unwrap_or(b.len())..].to_vec();
    let recortar_der =
        |b: &[u8]| b[..b.iter().rposition(|&c| c != b' ').map_or(0, |p| p + 1)].to_vec();
    Ok(match f {
        Upper => V::C(cp.mayusculas(&cad(tomar(&mut a, 0))?)),
        Lower => V::C(cp.minusculas(&cad(tomar(&mut a, 0))?)),
        Alltrim => V::C(recortar_izq(&recortar_der(&cad(tomar(&mut a, 0))?))),
        Ltrim => V::C(recortar_izq(&cad(tomar(&mut a, 0))?)),
        Rtrim => V::C(recortar_der(&cad(tomar(&mut a, 0))?)),
        Padl | Padr => {
            let n_args = a.len();
            let b = cad(tomar(&mut a, 0))?;
            let n = cantidad(tomar(&mut a, 1))?;
            let relleno = if n_args == 3 {
                cad(tomar(&mut a, 2))?.first().copied().unwrap_or(b' ')
            } else {
                b' '
            };
            if b.len() >= n {
                V::C(b[..n].to_vec())
            } else if f == Padl {
                let mut v = vec![relleno; n - b.len()];
                v.extend_from_slice(&b);
                V::C(v)
            } else {
                let mut v = b;
                v.resize(n, relleno);
                V::C(v)
            }
        }
        Left => {
            let b = cad(tomar(&mut a, 0))?;
            let n = cantidad(tomar(&mut a, 1))?.min(b.len());
            V::C(b[..n].to_vec())
        }
        Right => {
            let b = cad(tomar(&mut a, 0))?;
            let n = cantidad(tomar(&mut a, 1))?.min(b.len());
            V::C(b[b.len() - n..].to_vec())
        }
        Substr => {
            let n_args = a.len();
            let b = cad(tomar(&mut a, 0))?;
            let ini = cantidad(tomar(&mut a, 1))?.max(1) - 1;
            if ini >= b.len() {
                V::C(Vec::new())
            } else {
                let largo = if n_args == 3 {
                    cantidad(tomar(&mut a, 2))?
                } else {
                    b.len() - ini
                };
                V::C(b[ini..(ini + largo).min(b.len())].to_vec())
            }
        }
        Str => {
            let n_args = a.len();
            let n = num(tomar(&mut a, 0))?;
            let largo = if n_args >= 2 {
                cantidad(tomar(&mut a, 1))?
            } else {
                10
            };
            let dec = if n_args >= 3 {
                cantidad(tomar(&mut a, 2))? as u32
            } else {
                0
            };
            V::C(str_vfp(n, largo, dec))
        }
        Dtos => match tomar(&mut a, 0) {
            V::D(f) => V::C(fecha_texto(f)),
            V::T(t) => V::C(fecha_texto(t.map(|t| t.date()))),
            otro => return Err(format!("DTOS({otro:?})")),
        },
        Ttoc => {
            let t = tomar(&mut a, 0);
            if entero(tomar(&mut a, 1))? != 1 {
                return Err("TTOC() solo se soporta con formato 1".into());
            }
            match t {
                V::T(Some(t)) => V::C(t.format("%Y%m%d%H%M%S").to_string().into_bytes()),
                V::T(None) => V::C(vec![b' '; 14]),
                otro => return Err(format!("TTOC({otro:?})")),
            }
        }
        Ttod => match tomar(&mut a, 0) {
            V::T(t) => V::D(t.map(|t| t.date())),
            otro => return Err(format!("TTOD({otro:?})")),
        },
        Bintoc => {
            let n_args = a.len();
            let n = entero(tomar(&mut a, 0))?;
            let tam = if n_args == 2 {
                entero(tomar(&mut a, 1))?
            } else {
                4
            };
            match tam {
                1 => {
                    let v = i8::try_from(n).map_err(|_| "BINTOC(): fuera de rango")?;
                    V::C(vec![(v as u8) ^ 0x80])
                }
                2 => {
                    let v = i16::try_from(n).map_err(|_| "BINTOC(): fuera de rango")?;
                    let mut b = v.to_be_bytes();
                    b[0] ^= 0x80;
                    V::C(b.to_vec())
                }
                4 => {
                    let v = i32::try_from(n).map_err(|_| "BINTOC(): fuera de rango")?;
                    V::C(clave::entero_ordenable(v).to_vec())
                }
                otro => return Err(format!("BINTOC() con tamaño {otro} no soportado")),
            }
        }
        Iif => unreachable!("IIF se evalúa antes"),
        Deleted => V::L(ctx.registro.first() == Some(&BANDERA_BORRADO)),
        Isnull => V::L(matches!(a[0], V::Nulo)),
        Empty => V::L(match &a[0] {
            V::C(b) => b.iter().all(|&c| c == b' ' || c == 0),
            V::N(d) => d.is_zero(),
            V::D(f) => f.is_none(),
            V::T(t) => t.is_none(),
            V::L(b) => !b,
            V::Nulo => false,
        }),
        Val => {
            let b = cad(tomar(&mut a, 0))?;
            let t = String::from_utf8_lossy(&b);
            let t = t.trim();
            let fin = t
                .char_indices()
                .find(|&(i, c)| {
                    !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+')))
                })
                .map_or(t.len(), |(i, _)| i);
            V::N(Decimal::from_str(&t[..fin]).unwrap_or(Decimal::ZERO))
        }
        Len => V::N(Decimal::from(cad(tomar(&mut a, 0))?.len())),
        Year | Month | Day => {
            let self_nombre = f;
            let f = match tomar(&mut a, 0) {
                V::D(f) => f,
                V::T(t) => t.map(|t| t.date()),
                otro => return Err(format!("{self_nombre:?}({otro:?})")),
            };
            let fecha = f;
            V::N(Decimal::from(match fecha {
                None => 0,
                Some(d) => match self_nombre {
                    Year => d.year() as i64,
                    Month => d.month() as i64,
                    _ => d.day() as i64,
                },
            }))
        }
        Chr => V::C(vec![
            u8::try_from(entero(tomar(&mut a, 0))?).map_err(|_| "CHR() fuera de rango")?
        ]),
        Space => V::C(vec![b' '; cantidad(tomar(&mut a, 0))?]),
        Replicate => {
            let b = cad(tomar(&mut a, 0))?;
            V::C(b.repeat(cantidad(tomar(&mut a, 1))?))
        }
        Int => V::N(num(tomar(&mut a, 0))?.trunc()),
        Abs => V::N(num(tomar(&mut a, 0))?.abs()),
        Round => {
            let n = num(tomar(&mut a, 0))?;
            let d = entero(tomar(&mut a, 1))?;
            if d < 0 {
                return Err("ROUND() con decimales negativos no soportado".into());
            }
            V::N(n.round_dp_with_strategy(d as u32, RoundingStrategy::MidpointAwayFromZero))
        }
    })
}

#[cfg(test)]
mod pruebas {
    use super::*;

    /// Cabecera VFP con NOMBRE C(10), IMPORTE N(8,2), FECHA D, ACTIVO L,
    /// CUENTA I.
    fn cabecera() -> Cabecera {
        let campos: [(&str, u8, u8, u8); 5] = [
            ("NOMBRE", b'C', 10, 0),
            ("IMPORTE", b'N', 8, 2),
            ("FECHA", b'D', 8, 0),
            ("ACTIVO", b'L', 1, 0),
            ("CUENTA", b'I', 4, 0),
        ];
        let largo_cab = 32 + 32 * campos.len() + 1 + 263;
        let largo_reg: usize = 1 + campos.iter().map(|c| c.2 as usize).sum::<usize>();
        let mut b = vec![0u8; 32];
        b[0] = 0x30;
        b[8..10].copy_from_slice(&(largo_cab as u16).to_le_bytes());
        b[10..12].copy_from_slice(&(largo_reg as u16).to_le_bytes());
        b[29] = 0x03;
        let mut desp = 1u32;
        for (nombre, tipo, largo, dec) in campos {
            let mut d = [0u8; 32];
            d[..nombre.len()].copy_from_slice(nombre.as_bytes());
            d[11] = tipo;
            d[12..16].copy_from_slice(&desp.to_le_bytes());
            d[16] = largo;
            d[17] = dec;
            b.extend_from_slice(&d);
            desp += largo as u32;
        }
        b.push(0x0D);
        b.extend_from_slice(&[0u8; 263]);
        Cabecera::interpretar(&b).unwrap()
    }

    fn registro(nombre: &str, importe: &str, fecha: &str, activo: u8, cuenta: i32) -> Vec<u8> {
        let mut r = vec![b' '];
        let mut campo = |v: &[u8], largo: usize, derecha: bool| {
            let mut c = vec![b' '; largo];
            if derecha {
                c[largo - v.len()..].copy_from_slice(v);
            } else {
                c[..v.len()].copy_from_slice(v);
            }
            r.extend_from_slice(&c);
        };
        campo(&Codepage::Windows1252.codificar(nombre).unwrap(), 10, false);
        campo(importe.as_bytes(), 8, true);
        campo(fecha.as_bytes(), 8, false);
        campo(&[activo], 1, false);
        r.extend_from_slice(&cuenta.to_le_bytes());
        r
    }

    fn eval(expr: &str, reg: &[u8]) -> Result<V, String> {
        let cab = cabecera();
        let e =
            Expresion::compilar(expr, &cab, Codepage::Windows1252).map_err(|e| e.to_string())?;
        e.evaluar(&Contexto {
            cabecera: &cab,
            registro: reg,
        })
    }

    fn base() -> Vec<u8> {
        registro("Peña", "-12.50", "20261210", b'T', 42)
    }

    fn c(s: &str) -> V {
        V::C(Codepage::Windows1252.codificar(s).unwrap())
    }

    fn n(s: &str) -> V {
        V::N(Decimal::from_str_exact(s).unwrap())
    }

    #[test]
    fn campos_y_funciones_de_texto() {
        let r = base();
        assert_eq!(eval("NOMBRE", &r).unwrap(), c("Peña      "));
        assert_eq!(eval("upper(nombre)", &r).unwrap(), c("PEÑA      "));
        assert_eq!(eval("UPPE(NOMBRE)", &r).unwrap(), c("PEÑA      "));
        assert_eq!(eval("ALLTRIM(NOMBRE)+'x'", &r).unwrap(), c("Peñax"));
        assert_eq!(eval("NOMBRE-'x'", &r).unwrap(), c("Peñax      "));
        assert_eq!(
            eval("PADL(ALLTRIM(NOMBRE),6,'0')", &r).unwrap(),
            c("00Peña")
        );
        assert_eq!(eval("LEFT(NOMBRE,2)+RIGHT('abc',1)", &r).unwrap(), c("Pec"));
        assert_eq!(eval("SUBSTR(NOMBRE,2,2)", &r).unwrap(), c("eñ"));
        assert_eq!(eval("tabla.NOMBRE", &r).unwrap(), c("Peña      "));
        assert_eq!(eval("t->NOMBRE", &r).unwrap(), c("Peña      "));
        assert_eq!(eval("[a]+\"b\"+'c'", &r).unwrap(), c("abc"));
        assert_eq!(eval("LEN(NOMBRE)", &r).unwrap(), n("10"));
    }

    #[test]
    fn numeros_y_str() {
        let r = base();
        assert_eq!(eval("IMPORTE", &r).unwrap(), n("-12.50"));
        assert_eq!(eval("STR(IMPORTE,8,2)", &r).unwrap(), c("  -12.50"));
        assert_eq!(eval("STR(IMPORTE,5,1)", &r).unwrap(), c("-12.5"));
        // Sin sitio para los decimales se pierden; sin sitio para la parte
        // entera, asteriscos.
        assert_eq!(eval("STR(IMPORTE,3)", &r).unwrap(), c("-13"));
        assert_eq!(eval("STR(IMPORTE,2)", &r).unwrap(), c("**"));
        assert_eq!(eval("STR(CUENTA)", &r).unwrap(), c("        42"));
        assert_eq!(eval("CUENTA*2+1", &r).unwrap(), n("85"));
        assert_eq!(eval("VAL('12.5')", &r).unwrap(), n("12.5"));
        assert_eq!(eval("ROUND(2.345,2)", &r).unwrap(), n("2.35"));
        assert_eq!(eval("INT(-2.7)", &r).unwrap(), n("-2"));
        assert_eq!(eval("ABS(IMPORTE)", &r).unwrap(), n("12.50"));
    }

    #[test]
    fn fechas() {
        let r = base();
        assert_eq!(eval("DTOS(FECHA)", &r).unwrap(), c("20261210"));
        assert_eq!(eval("DTOS(FECHA+22)", &r).unwrap(), c("20270101"));
        assert_eq!(eval("YEAR(FECHA)", &r).unwrap(), n("2026"));
        assert_eq!(eval("MONTH(FECHA)", &r).unwrap(), n("12"));
        assert_eq!(eval("FECHA - {^2026-12-01}", &r).unwrap(), n("9"));
        let vacia = registro("x", "0", "", b'F', 0);
        assert_eq!(eval("DTOS(FECHA)", &vacia).unwrap(), c("        "));
        assert_eq!(eval("EMPTY(FECHA)", &vacia).unwrap(), V::L(true));
    }

    #[test]
    fn logicos_y_comparaciones() {
        let r = base();
        assert_eq!(eval("ACTIVO", &r).unwrap(), V::L(true));
        assert_eq!(
            eval(".NOT. ACTIVO .OR. CUENTA > 40", &r).unwrap(),
            V::L(true)
        );
        assert_eq!(eval("!ACTIVO AND CUENTA > 40", &r).unwrap(), V::L(false));
        assert_eq!(eval("IIF(ACTIVO, 'S', 'N')", &r).unwrap(), c("S"));
        // SET EXACT OFF: "=" compara hasta el largo del lado derecho.
        assert_eq!(eval("NOMBRE = 'Pe'", &r).unwrap(), V::L(true));
        assert_eq!(eval("NOMBRE == 'Pe'", &r).unwrap(), V::L(false));
        assert_eq!(eval("NOMBRE <> 'Pe'", &r).unwrap(), V::L(false));
        assert_eq!(eval("DELETED()", &r).unwrap(), V::L(false));
        let mut borrado = r.clone();
        borrado[0] = b'*';
        assert_eq!(eval("DELETED()", &borrado).unwrap(), V::L(true));
    }

    #[test]
    fn bintoc() {
        let r = base();
        // 42 como int32 big-endian con el bit de signo invertido.
        assert_eq!(
            eval("BINTOC(CUENTA)", &r).unwrap(),
            V::C(vec![0x80, 0, 0, 42])
        );
        assert_eq!(
            eval("BINTOC(-1)", &r).unwrap(),
            V::C(vec![0x7F, 0xFF, 0xFF, 0xFF])
        );
    }

    #[test]
    fn errores_de_compilacion() {
        let r = base();
        for malo in ["NOEXISTE", "UPPER(", "MIFUNCION(1)", "NOMBRE + 1", "'abc"] {
            assert!(eval(malo, &r).is_err(), "{malo}");
        }
        // Abreviatura ambigua: "S" no basta.
        assert!(eval("S(NOMBRE,1,1)", &r).is_err());
    }

    #[test]
    fn claves_de_enteros_como_vfp() {
        // Claves reales de un tag sobre un campo I (sc1001.NRO_TUR).
        let n = |x: i64| V::N(Decimal::from(x));
        assert_eq!(clave_de_valor(&n(1), 4, false).unwrap(), [0x80, 0, 0, 0x01]);
        assert_eq!(
            clave_de_valor(&n(0x51), 4, false).unwrap(),
            [0x80, 0, 0, 0x51]
        );
        assert_eq!(
            clave_de_valor(&n(-1), 4, false).unwrap(),
            [0x7F, 0xFF, 0xFF, 0xFF]
        );
        assert!(clave_de_valor(&V::N(Decimal::new(15, 1)), 4, false).is_err());
        // Tag que admite NULL: byte de marca delante, o todo ceros (dif5ca).
        assert_eq!(
            clave_de_valor(&V::C(b"AB".to_vec()), 6, true).unwrap(),
            [0x80, b'A', b'B', b' ', b' ', b' ']
        );
        assert_eq!(clave_de_valor(&V::Nulo, 6, true).unwrap(), [0; 6]);
        assert!(clave_de_valor(&V::Nulo, 6, false).is_err());
    }

    #[test]
    fn claves() {
        let r = base();
        let cab = cabecera();
        let ctx = Contexto {
            cabecera: &cab,
            registro: &r,
        };
        let e = Expresion::compilar("UPPER(NOMBRE)", &cab, Codepage::Windows1252).unwrap();
        assert_eq!(e.tipo(), Tipo::Caracter);
        assert_eq!(
            e.clave(&ctx, 12, false).unwrap(),
            Codepage::Windows1252.codificar("PEÑA        ").unwrap()
        );
        let e = Expresion::compilar("IMPORTE", &cab, Codepage::Windows1252).unwrap();
        assert_eq!(e.tipo(), Tipo::Numerico);
        assert_eq!(
            e.clave(&ctx, 8, false).unwrap(),
            clave::doble_ordenable(-12.5).to_vec()
        );
        assert!(e.campo_unico(&cab).is_some());
        let e = Expresion::compilar(
            "IIF(ACTIVO, UPPER(NOMBRE), STR(CUENTA)) + DTOS(FECHA) + NOMBRE",
            &cab,
            Codepage::Windows1252,
        )
        .unwrap();
        assert_eq!(
            e.campos_usados(&cab),
            ["ACTIVO", "NOMBRE", "CUENTA", "FECHA"]
        );
    }
}
