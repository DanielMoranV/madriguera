//! Código de integridad referencial (RI) que genera el asistente de VFP 9
//! en los procedimientos almacenados de un DBC.
//!
//! Lo que VFP ejecuta al escribir es este código, no la columna `RIINFO` de
//! las relaciones (que puede estar desactualizada: `docs/LECCIONES.md`, 21).
//! Solo se reconoce el código del generador **letra por letra** (tras quitar
//! comentarios, mayúsculas y espacios): de cada trigger se extraen sus
//! parámetros, se vuelve a generar con la plantilla y se compara. Lo que no
//! coincide se trata como un trigger desconocido.
//!
//! Variantes reconocidas: borrado en cascada y actualización en cascada.
//! Restrict, ignore con código o insert quedan sin reconocer.

use std::collections::BTreeMap;

/// Marcas que el asistente pone alrededor de su código.
const CABECERA: &str = "**__RI_HEADER!@ Do NOT REMOVE or MODIFY this line!!!! @!__RI_HEADER**";
const PIE: &str = "**__RI_FOOTER!@ Do NOT REMOVE or MODIFY this line!!!! @!__RI_FOOTER**";

/// Procedimientos auxiliares comunes a todos los triggers.
const AUXILIARES: &str = r#"procedure RIDELETE
local llRetVal
llRetVal=.t.
 IF (ISRLOCKED() and !deleted()) OR !RLOCK()
    llRetVal=.F.
  ELSE
    IF !deleted()
      DELETE
      IF CURSORGETPROP('BUFFERING') > 1
      	=TABLEUPDATE()
      ENDIF
      llRetVal=pnerror=0
    ENDIF not already deleted
  ENDIF
  UNLOCK RECORD (RECNO())
RETURN llRetVal

procedure RIUPDATE
lparameters tcFieldName,tcNewValue,tcCascadeParent
local llRetVal
llRetVal=.t.
 IF ISRLOCKED() OR !RLOCK()
    llRetVal=.F.
  ELSE
    IF EVAL(tcFieldName)<>tcNewValue
      PRIVATE pcCascadeParent
      pcCascadeParent=upper(iif(type("tcCascadeParent")<>"C","",tcCascadeParent))
      REPLACE (tcFieldName) WITH tcNewValue
      IF CURSORGETPROP('BUFFERING') > 1
      	=TABLEUPDATE()
      ENDIF
      llRetVal=pnerror=0
    ENDIF values don't already match
  ENDIF it's locked already, or I was able to lock it
  UNLOCK RECORD (RECNO())
return llRetVal

procedure rierror
parameters tnErrNo,tcMessage,tcCode,tcProgram
local lnErrorRows,lnXX
lnErrorRows=alen(gaErrors,1)
if type('gaErrors[lnErrorRows,1]')<>"L"
  dimension gaErrors[lnErrorRows+1,alen(gaErrors,2)]
  lnErrorRows=lnErrorRows+1
endif
gaErrors[lnErrorRows,1]=tnErrNo
gaErrors[lnErrorRows,2]=tcMessage
gaErrors[lnErrorRows,3]=tcCode
gaErrors[lnErrorRows,4]=""
lnXX=1
do while !empty(program(lnXX))
  gaErrors[lnErrorRows,4]=gaErrors[lnErrorRows,4]+","+;
  program(lnXX)
  lnXX=lnXX+1
enddo
gaErrors[lnErrorRows,5]=pcParentDBF
gaErrors[lnErrorRows,6]=pnParentRec
gaErrors[lnErrorRows,7]=pcParentID
gaErrors[lnErrorRows,8]=pcParentExpr
gaErrors[lnErrorRows,9]=pcChildDBF
gaErrors[lnErrorRows,10]=pnChildRec
gaErrors[lnErrorRows,11]=pcChildID
gaErrors[lnErrorRows,12]=pcChildExpr
return tnErrNo


PROCEDURE riopen
PARAMETERS tcTable,tcOrder

LOCAL lcCurWkArea,lcNewWkArea,lnInUseSpot,lnOccurs,lnOccurance
lnInUseSpot=0
lnOccurs = OCCURS(UPPER(tcTable)+"*",UPPER(pcRIcursors))
FOR lnOccurance = 1 TO lnOccurs
	lnInUseSpot=ATC(tcTable+"*",pcRIcursors,lnOccurance)
	IF ISDIGIT(SUBSTR(pcRIcursors,lnInUseSpot-1,1)) OR;
		 EMPTY(SUBSTR(pcRIcursors,lnInUseSpot-1,1))
		EXIT
	ENDIF
	lnInUseSpot=0
ENDFOR

IF lnInUseSpot=0
  lcCurWkArea=select()
  SELECT 0
  lcNewWkArea=select()
  IF NOT EMPTY(tcOrder)
    USE (tcTable) AGAIN ORDER (tcOrder) ;
      ALIAS ("__ri"+LTRIM(STR(SELECT()))) share
  ELSE
    USE (tcTable) AGAIN ALIAS ("__ri"+LTRIM(STR(SELECT()))) share
  ENDIF
  if pnerror=0
    pcRIcursors=pcRIcursors+upper(tcTable)+"?"+STR(SELECT(),5)
  else
    lcNewWkArea=0
  endif something bad happened while attempting to open the file
ELSE
  lcNewWkArea=val(substr(pcRIcursors,lnInUseSpot+len(tcTable)+1,5))
  pcRIcursors = strtran(pcRIcursors,upper(tcTable)+"*"+str(lcNewWkArea,5),;
    upper(tcTable)+"?"+str(lcNewWkArea,5))
  IF NOT EMPTY(tcOrder)
    SET ORDER TO (tcOrder) IN (lcNewWkArea)
  ENDIF sent an order
  if pnerror<>0
    lcNewWkArea=0
  endif something bad happened while setting order
ENDIF
RETURN (lcNewWkArea)


PROCEDURE riend
PARAMETERS tlSuccess
local lnXX,lnSpot,lcWorkArea
IF tlSuccess
  END TRANSACTION
ELSE
  SET DELETED OFF
  ROLLBACK
  SET DELETED ON
ENDIF
IF EMPTY(pcRIolderror)
  ON ERROR
ELSE
  ON ERROR &pcRIolderror.
ENDIF
FOR lnXX=1 TO occurs("*",pcRIcursors)
  lnSpot=atc("*",pcRIcursors,lnXX)+1
  USE IN (VAL(substr(pcRIcursors,lnSpot,5)))
ENDFOR
IF pcOldCompat = "ON"
	SET COMPATIBLE ON
ENDIF
IF pcOldDele="OFF"
  SET DELETED OFF
ENDIF
IF pcOldExact="ON"
  SET EXACT ON
ENDIF
IF pcOldTalk="ON"
  SET TALK ON
ENDIF
do case
  case empty(pcOldDBC)
    set data to
  case pcOldDBC<>DBC()
    set data to (pcOldDBC)
endcase
RETURN .T.


PROCEDURE rireuse
* rireuse.prg
PARAMETERS tcTableName,tcWkArea
pcRIcursors = strtran(pcRIcursors,upper(tcTableName)+"?"+str(tcWkArea,5),;
  upper(tcTableName)+"*"+str(tcWkArea,5))
RETURN .t.
"#;

/// Inicio común de los triggers.
const INICIO: &str = r#"LOCAL llRetVal
llRetVal = .t.
PRIVATE pcParentDBF,pnParentRec,pcChildDBF,pnChildRec,pcParentID,pcChildID
PRIVATE pcParentExpr,pcChildExpr
STORE "" TO pcParentDBF,pcChildDBF,pcParentID,pcChildID,pcParentExpr,pcChildExpr
STORE 0 TO pnParentRec,pnChildRec
IF _triggerlevel=1
  BEGIN TRANSACTION
  PRIVATE pcRIcursors,pcRIwkareas,pcRIolderror,pnerror,;
  pcOldDele,pcOldExact,pcOldTalk,pcOldCompat,PcOldDBC
  pcOldTalk=SET("TALK")
  SET TALK OFF
  pcOldDele=SET("DELETED")
  pcOldExact=SET("EXACT")
  pcOldCompat=SET("COMPATIBLE")
  SET COMPATIBLE OFF
  SET DELETED ON
  SET EXACT OFF
  pcRIcursors=""
  pcRIwkareas=""
  pcRIolderror=ON("error")
  pnerror=0
  ON ERROR pnerror=rierror(ERROR(),message(),message(1),program())
  IF TYPE('gaErrors(1)')<>"U"
    release gaErrors
  ENDIF
  PUBLIC gaErrors(1,12)
  pcOldDBC=DBC()
  SET DATA TO ("{dbc}")
ENDIF first trigger
"#;

const BORRAR_LOCALES: &str = r#"LOCAL lcParentID && parent's value to be sought in child
LOCAL lcChildWkArea && child work area handle returned by riopen
LOCAL lcParentWkArea
LOCAL llDelHeaderarea
LOCAL lcStartArea
lcStartArea=select()
llRetVal=.t.
lcParentWkArea=select()
"#;

/// Un hijo borrado en cascada.
const BORRAR_CASCADA: &str = r#"SELECT (lcParentWkArea)
pcParentDBF=dbf()
pnParentRec=recno()
STORE {expr_padre} TO lcParentID,pcParentID
pcParentExpr="{expr_padre}"
lcChildWkArea=riopen("{hija}","{tag}")
IF lcChildWkArea<=0
  IF _triggerlevel=1
    DO riend WITH .F.
  ENDIF at the end of the highest trigger level
  RETURN .F.
ENDIF not able to open the child work area
pcChildDBF=dbf(lcChildWkArea)
SELECT (lcChildWkArea)
SEEK lcParentID
SCAN WHILE {expr_hija}=lcParentID AND llRetVal
  pnChildRec=recno()
  pcChildID={expr_hija}
  pcChildExpr="{expr_hija}"
  llRetVal=ridelete()
ENDSCAN get all of the {hija} records
=rireuse("{hija}",lcChildWkArea)
IF NOT llRetVal
  IF _triggerlevel=1
    DO riend WITH llRetVal
  ENDIF at the end of the highest trigger level
  SELECT (lcStartArea)
  RETURN llRetVal
ENDIF
"#;

const ACTUALIZAR_LOCALES: &str = r#"LOCAL lcParentID && parent's value to be sought in child
LOCAL lcOldParentID && previous parent id value
LOCAL lcChildWkArea && child work area handle returned by riopen
LOCAL lcChildID && child's value to be sought in parent
LOCAL lcOldChildID && old child id value
LOCAL lcParentWkArea && parentwork area handle returned by riopen
LOCAL lcStartArea
lcStartArea=select()
llRetVal=.t.
lcParentWkArea=select()
"#;

/// Un hijo actualizado en cascada si cambia la clave del padre.
const ACTUALIZAR_CASCADA: &str = r#"SELECT (lcParentWkArea)
pcParentDBF=dbf()
pnParentRec=recno()
lcOldParentID=OLDVAL("{expr_padre}")
pcParentID=lcOldParentID
pcParentExpr="{expr_padre}"
lcParentID={expr_padre}
IF lcParentID<>lcOldParentID
  lcChildWkArea=riopen("{hija}")
  IF lcChildWkArea<=0
    IF _triggerlevel=1
      DO riend WITH .F.
    ENDIF at the end of the highest trigger level
    SELECT (lcStartArea)
    RETURN .F.
  ENDIF not able to open the child work area
  pcChildDBF=dbf(lcChildWkArea)
  SELECT (lcChildWkArea)
  SCAN FOR {expr_hija}=lcOldParentID
    pnChildRec=recno()
    pcChildID={expr_hija}
    pcChildExpr="{expr_hija}"
    IF NOT llRetVal
      EXIT
    ENDIF && not llretval
    llRetVal=riupdate("{expr_hija}",lcParentID,"{PADRE}")
  ENDSCAN get all of the {hija} records
  =rireuse("{hija}",lcChildWkArea)
  IF NOT llRetVal
    IF _triggerlevel=1
      DO riend WITH llRetVal
    ENDIF at the end of the highest trigger level
    SELECT (lcStartArea)
    RETURN llRetVal
  ENDIF
ENDIF this parent id changed
"#;

const FINAL: &str = r#"IF _triggerlevel=1
  do riend with llRetVal
ENDIF at the end of the highest trigger level
SELECT (lcStartArea)
RETURN llRetVal
"#;

/// Una tabla hija afectada por un trigger del padre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cascada {
    /// Nombre de la tabla hija en el DBC, en minúsculas.
    pub hija: String,
    /// Tag de la hija por el que se buscan los hijos (solo en el borrado).
    pub tag_hija: Option<String>,
    /// Expresión de la clave en el padre y en la hija (nombres de campo, en
    /// mayúsculas).
    pub expr_padre: String,
    pub expr_hija: String,
}

/// Qué hace un trigger RI reconocido, o por qué no se reconoce.
pub type Trigger = Result<Vec<Cascada>, String>;

/// Código RI de un DBC.
#[derive(Debug, Clone, Default)]
pub struct Ri {
    /// Por tabla (en minúsculas): trigger de borrado y de actualización.
    borrar: BTreeMap<String, Trigger>,
    actualizar: BTreeMap<String, Trigger>,
}

impl Ri {
    /// Cascadas del trigger `__RI_DELETE_tabla`; `None` si no hay tal
    /// procedimiento.
    pub fn borrar(&self, tabla: &str) -> Option<&Trigger> {
        self.borrar.get(&tabla.to_ascii_lowercase())
    }
    /// Cascadas del trigger `__RI_UPDATE_tabla`.
    pub fn actualizar(&self, tabla: &str) -> Option<&Trigger> {
        self.actualizar.get(&tabla.to_ascii_lowercase())
    }

    /// Todas las cascadas reconocidas, de borrado y de actualización, como
    /// `(tabla padre en minúsculas, cascada)`, sin repetir la misma hija por
    /// la misma clave.
    pub fn cascadas(&self) -> Vec<(&str, &Cascada)> {
        let mut v: Vec<(&str, &Cascada)> = Vec::new();
        for (padre, t) in self.borrar.iter().chain(&self.actualizar) {
            for c in t.iter().flatten() {
                let igual = |(p, x): &(&str, &Cascada)| {
                    *p == padre.as_str()
                        && x.hija.eq_ignore_ascii_case(&c.hija)
                        && x.expr_padre.eq_ignore_ascii_case(&c.expr_padre)
                        && x.expr_hija.eq_ignore_ascii_case(&c.expr_hija)
                };
                if !v.iter().any(igual) {
                    v.push((padre, c));
                }
            }
        }
        v
    }
}

/// Analiza el código de los procedimientos almacenados. Error si no hay
/// código del asistente o si sus procedimientos comunes no son los de VFP 9;
/// un trigger que no se reconoce queda como `Err` en su tabla.
pub fn analizar(codigo: &str) -> Result<Ri, String> {
    let codigo = codigo.replace("\r\n", "\n");
    let inicio = codigo
        .find(CABECERA)
        .ok_or("no hay código del asistente de integridad referencial")?;
    let fin = codigo[inicio..]
        .find(PIE)
        .map(|f| inicio + f)
        .ok_or("falta la marca final del código de integridad referencial")?;
    let ri = &codigo[inicio + CABECERA.len()..fin];
    let mut procs: Vec<(String, Vec<String>)> = Vec::new();
    for linea in normalizar(ri) {
        let mut palabras = linea.splitn(2, ' ');
        let primera = palabras.next().unwrap_or("");
        if primera == "procedure" || primera == "function" {
            let nombre = palabras.next().unwrap_or("").trim().to_string();
            procs.push((nombre, vec![linea]));
        } else if let Some((_, cuerpo)) = procs.last_mut() {
            cuerpo.push(linea);
        } else {
            return Err(format!("código fuera de un procedimiento: {linea}"));
        }
    }
    let esperados = procedimientos(AUXILIARES);
    for (nombre, cuerpo) in &esperados {
        let hay: Vec<_> = procs.iter().filter(|(n, _)| n == nombre).collect();
        match hay.as_slice() {
            [(_, c)] if c == cuerpo => {}
            [] => return Err(format!("falta el procedimiento {nombre}")),
            [_] => {
                return Err(format!(
                    "el procedimiento {nombre} no es el del asistente de VFP 9"
                ))
            }
            _ => return Err(format!("el procedimiento {nombre} está repetido")),
        }
    }
    let mut r = Ri::default();
    for (nombre, cuerpo) in &procs {
        if esperados.iter().any(|(n, _)| n == nombre) {
            continue;
        }
        if let Some(tabla) = nombre.strip_prefix("__ri_delete_") {
            r.borrar
                .insert(tabla.to_string(), reconocer(cuerpo, tabla, Tipo::Borrar));
        } else if let Some(tabla) = nombre.strip_prefix("__ri_update_") {
            r.actualizar.insert(
                tabla.to_string(),
                reconocer(cuerpo, tabla, Tipo::Actualizar),
            );
        }
    }
    Ok(r)
}

#[derive(Clone, Copy)]
enum Tipo {
    Borrar,
    Actualizar,
}

/// Extrae los parámetros, regenera el trigger y lo compara.
fn reconocer(cuerpo: &[String], tabla: &str, tipo: Tipo) -> Trigger {
    let dbc = cuerpo
        .iter()
        .find_map(|l| l.strip_prefix("set data to (\"")?.strip_suffix("\")"))
        .ok_or("no se encuentra SET DATA TO")?;
    let mut cascadas = Vec::new();
    let mut i = 0;
    while i < cuerpo.len() {
        let l = &cuerpo[i];
        let c = match tipo {
            Tipo::Borrar => l
                .strip_prefix("store ")
                .and_then(|r| r.strip_suffix(" to lcparentid,pcparentid"))
                .map(|padre| {
                    let rio = cuerpo.get(i + 2).and_then(|x| {
                        x.strip_prefix("lcchildwkarea=riopen(\"")?
                            .strip_suffix("\")")
                    });
                    let hijo = cuerpo.get(i + 12).and_then(|x| {
                        x.strip_prefix("scan while ")?
                            .strip_suffix("=lcparentid and llretval")
                    });
                    (padre, rio, hijo)
                }),
            Tipo::Actualizar => l
                .strip_prefix("lcoldparentid=oldval(\"")
                .and_then(|r| r.strip_suffix("\")"))
                .map(|padre| {
                    let rio = cuerpo.get(i + 5).and_then(|x| {
                        x.strip_prefix("lcchildwkarea=riopen(\"")?
                            .strip_suffix("\")")
                    });
                    let hijo = cuerpo
                        .get(i + 15)
                        .and_then(|x| x.strip_prefix("scan for ")?.strip_suffix("=lcoldparentid"));
                    (padre, rio, hijo)
                }),
        };
        if let Some((padre, Some(rio), Some(hijo))) = c {
            let (hija, tag) = match tipo {
                Tipo::Borrar => match rio.split_once("\",\"") {
                    Some((h, t)) => (h, Some(t.to_string())),
                    None => return Err("riopen sin tag en un borrado".into()),
                },
                Tipo::Actualizar => (rio, None),
            };
            if !es_nombre(padre) || !es_nombre(hijo) || !es_nombre(hija) {
                return Err(format!(
                    "expresión de clave no reconocida ({padre} / {hijo})"
                ));
            }
            cascadas.push(Cascada {
                hija: hija.to_string(),
                tag_hija: tag,
                expr_padre: padre.to_ascii_uppercase(),
                expr_hija: hijo.to_ascii_uppercase(),
            });
        }
        i += 1;
    }
    let generado = normalizar(&trigger(tabla, dbc, tipo, &cascadas));
    if generado != cuerpo {
        let n = generado
            .iter()
            .zip(cuerpo)
            .position(|(a, b)| a != b)
            .unwrap_or(generado.len().min(cuerpo.len()));
        return Err(format!(
            "el código RI de {tabla} no es el del asistente (cascada) de VFP 9: \
             línea {} {:?}",
            n + 1,
            cuerpo.get(n).map(String::as_str).unwrap_or("(fin)")
        ));
    }
    Ok(cascadas)
}

fn es_nombre(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn trigger(tabla: &str, dbc: &str, tipo: Tipo, cascadas: &[Cascada]) -> String {
    let mut s = match tipo {
        Tipo::Borrar => format!("PROCEDURE __RI_DELETE_{tabla}\n"),
        Tipo::Actualizar => format!("procedure __RI_UPDATE_{tabla}\n"),
    };
    s += &INICIO.replace("{dbc}", dbc);
    s += match tipo {
        Tipo::Borrar => BORRAR_LOCALES,
        Tipo::Actualizar => ACTUALIZAR_LOCALES,
    };
    for c in cascadas {
        let plantilla = match tipo {
            Tipo::Borrar => BORRAR_CASCADA,
            Tipo::Actualizar => ACTUALIZAR_CASCADA,
        };
        s += &plantilla
            .replace("{expr_padre}", &c.expr_padre)
            .replace("{expr_hija}", &c.expr_hija)
            .replace("{hija}", &c.hija)
            .replace("{tag}", c.tag_hija.as_deref().unwrap_or(""))
            .replace("{PADRE}", &tabla.to_ascii_uppercase());
    }
    s + FINAL
}

/// Triggers de una tabla padre para [`generar`].
#[derive(Debug, Clone, Default)]
pub struct TriggersTabla {
    pub tabla: String,
    pub borrar: Option<Vec<Cascada>>,
    pub actualizar: Option<Vec<Cascada>>,
}

/// Código RI como lo genera el asistente de VFP 9 (para pruebas y para los
/// experimentos contra VFP real). Líneas CRLF, con las marcas.
pub fn generar(dbc: &str, tablas: &[TriggersTabla]) -> String {
    let mut s = String::from("\n");
    s += CABECERA;
    s += "\n";
    s += AUXILIARES;
    for t in tablas {
        if let Some(c) = &t.borrar {
            s += "\n";
            s += &trigger(&t.tabla, dbc, Tipo::Borrar, c);
        }
        if let Some(c) = &t.actualizar {
            s += "\n";
            s += &trigger(&t.tabla, dbc, Tipo::Actualizar, c);
        }
    }
    s += PIE;
    s += "\n";
    s.replace('\n', "\r\n")
}

/// Procedimientos de un texto ya conocido: (nombre, líneas normalizadas).
fn procedimientos(texto: &str) -> Vec<(String, Vec<String>)> {
    let mut v: Vec<(String, Vec<String>)> = Vec::new();
    for l in normalizar(texto) {
        if let Some(n) = l.strip_prefix("procedure ") {
            v.push((n.trim().to_string(), vec![l.clone()]));
        } else if let Some((_, c)) = v.last_mut() {
            c.push(l);
        }
    }
    v
}

/// Líneas sin comentarios ni espacios sobrantes, en minúsculas. VFP ignora
/// el texto tras `ENDIF`, `ENDSCAN`... y tras `&&`.
fn normalizar(texto: &str) -> Vec<String> {
    texto
        .lines()
        .filter_map(|l| {
            let l = match l.find("&&") {
                Some(i) => &l[..i],
                None => l,
            };
            let l = l.trim();
            if l.is_empty() || l.starts_with('*') {
                return None;
            }
            let l = l.to_ascii_lowercase();
            let mut palabras = l.split_whitespace();
            let primera = palabras.next().unwrap_or("");
            if ["endif", "endscan", "endfor", "enddo", "endcase", "endproc"].contains(&primera) {
                return Some(primera.to_string());
            }
            Some(
                std::iter::once(primera)
                    .chain(palabras)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
        .collect()
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn cascada(hija: &str, tag: Option<&str>, clave: &str) -> Cascada {
        Cascada {
            hija: hija.into(),
            tag_hija: tag.map(Into::into),
            expr_padre: clave.into(),
            expr_hija: clave.into(),
        }
    }

    fn ejemplo() -> String {
        generar(
            "DATA",
            &[TriggersTabla {
                tabla: "p".into(),
                borrar: Some(vec![
                    cascada("h1", Some("num"), "NUM"),
                    cascada("h2", Some("num"), "NUM"),
                ]),
                actualizar: Some(vec![cascada("h1", None, "NUM")]),
            }],
        )
    }

    #[test]
    fn reconoce_lo_generado() {
        let ri = analizar(&ejemplo()).unwrap();
        let b = ri.borrar("P").unwrap().as_ref().unwrap();
        assert_eq!(b.len(), 2);
        assert_eq!(b[1], cascada("h2", Some("num"), "NUM"));
        let a = ri.actualizar("p").unwrap().as_ref().unwrap();
        assert_eq!(a, &vec![cascada("h1", None, "NUM")]);
        assert!(ri.borrar("h1").is_none());
    }

    #[test]
    fn cualquier_cambio_deja_de_reconocerse() {
        let base = ejemplo();
        // En un trigger: la tabla queda sin reconocer.
        let x = base.replacen("llRetVal=ridelete()", "llRetVal=.t.", 1);
        let ri = analizar(&x).unwrap();
        assert!(ri.borrar("p").unwrap().is_err());
        assert!(ri.actualizar("p").unwrap().is_ok());
        let x = base.replacen(
            "SCAN FOR NUM=lcOldParentID",
            "SCAN FOR NUM=lcOldParentID AND .F.",
            1,
        );
        assert!(analizar(&x).unwrap().actualizar("p").unwrap().is_err());
        // En un auxiliar: todo el código.
        let x = base.replacen("IF !deleted()", "IF .T.", 1);
        assert!(analizar(&x).is_err());
        // Sin marcas.
        assert!(analizar(&base.replace(CABECERA, "")).is_err());
        // Comentarios, mayúsculas y espacios no importan.
        let x = base
            .replace("SEEK lcParentID", "seek   lcParentID  && busca")
            .replace("ENDSCAN get all", "ENDSCAN otra cosa");
        assert!(analizar(&x).unwrap().borrar("p").unwrap().is_ok());
    }
}
