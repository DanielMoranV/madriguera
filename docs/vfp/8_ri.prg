* Experimento de la fase 8: triggers de integridad referencial (RI) en
* cascada, con el código que genera el asistente RI de VFP 9.
*
* El código RI (ri_codigo.prg) lo genera Madriguera con su plantilla
* (crates/madriguera/src/ri.rs, prueba ignorada volcar_ri_del_experimento).
* Que VFP lo acepte y lo ejecute confirma que la plantilla es la del
* asistente.
*
* Prepara en lcBase\base un DBC RID con:
*   P  (NUM C(10), DATO C(10)), tag NUM; 5 padres P1..P5
*   H1 (NUM C(10), LIN N(3)),   tag NUM; 3 hijos por padre + uno ya borrado de P2
*   H2 (NUM C(10), LIN N(3)),   tag NUM; 2 hijos por padre
* con los triggers __ri_delete_p() y __ri_update_p(), y lo copia a:
*   a  DELETE de P2 en VFP (para el diferencial con Madriguera, que hará lo
*      mismo sobre b).
*   b  sin tocar: la usa Madriguera.
*   c  DELETE de P3 con marcas para Process Monitor.
*   d  triggers instrumentados (traza() AND __ri_...()): qué trigger dispara
*      cada operación (DELETE, RECALL, REPLACE sin y con clave).
*
* Uso (en Windows):
*   1. Process Monitor: Filter > Process Name is vfp9.exe (Include) y
*      Path contains dif8 (Include). Options > Enable Advanced Output.
*      Vaciar la captura (Ctrl+X).
*   2. Borrar 8_ri.fxp si existe y DO 8_ri.prg desde VFP 9.
*   3. Al terminar: File > Save > All events, CSV, a lcBase\traza.csv.
*   4. Copiar lcBase\resultado.txt y lcBase\d\traza_triggers.txt en el
*      informe.

LOCAL lnI, lnJ, lnN
PRIVATE pcBase
pcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif8"

SET SAFETY OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 1
SET COLLATE TO "MACHINE"
SET DELETED OFF
CLOSE ALL
ERASE (ADDBS(pcBase) + "resultado.txt")
* Un error (por ejemplo, un trigger que falla) se anota y se sigue.
ON ERROR = STRTOFILE("ERROR " + TRANSFORM(ERROR()) + " " + MESSAGE() + " en " + ;
    PROGRAM() + CHR(13) + CHR(10), ADDBS(pcBase) + "resultado.txt", .T.)

* ---------------------------------------------------------------- base
SET EXCLUSIVE ON
MKDIR (ADDBS(pcBase) + "base")
CREATE DATABASE (ADDBS(pcBase) + "base\rid")
CREATE TABLE (ADDBS(pcBase) + "base\p") (num C(10), dato C(10))
INDEX ON num TAG num
CREATE TABLE (ADDBS(pcBase) + "base\h1") (num C(10), lin N(3))
INDEX ON num TAG num
CREATE TABLE (ADDBS(pcBase) + "base\h2") (num C(10), lin N(3))
INDEX ON num TAG num
FOR lnI = 1 TO 5
    INSERT INTO p VALUES ("P" + TRANSFORM(lnI), "D" + TRANSFORM(lnI))
    FOR lnJ = 1 TO 3
        INSERT INTO h1 VALUES ("P" + TRANSFORM(lnI), lnJ)
    ENDFOR
    FOR lnJ = 1 TO 2
        INSERT INTO h2 VALUES ("P" + TRANSFORM(lnI), lnJ)
    ENDFOR
ENDFOR
INSERT INTO h1 VALUES ("P2", 9)
SELECT h1
DELETE FOR lin = 9
APPEND PROCEDURES FROM (ADDBS(pcBase) + "ri_codigo.prg") OVERWRITE
CREATE TRIGGER ON p FOR DELETE AS __ri_delete_p()
CREATE TRIGGER ON p FOR UPDATE AS __ri_update_p()
CLOSE DATABASES ALL

= Copiar("a")
= Copiar("b")
= Copiar("c")
= Copiar("d")

* ------------------------------------------- d: qué trigger dispara cada operación
OPEN DATABASE (ADDBS(pcBase) + "d\rid") EXCLUSIVE
= STRTOFILE("PROCEDURE traza" + CHR(13) + CHR(10) + ;
    "LPARAMETERS tcQue" + CHR(13) + CHR(10) + ;
    "= STRTOFILE(tcQue + CHR(13) + CHR(10), pcTraza, .T.)" + CHR(13) + CHR(10) + ;
    "RETURN .T." + CHR(13) + CHR(10), ADDBS(pcBase) + "traza.prg")
APPEND PROCEDURES FROM (ADDBS(pcBase) + "traza.prg")
CREATE TRIGGER ON p FOR DELETE AS traza("trigger delete") AND __ri_delete_p()
CREATE TRIGGER ON p FOR UPDATE AS traza("trigger update") AND __ri_update_p()
CREATE TRIGGER ON p FOR INSERT AS traza("trigger insert")
CLOSE DATABASES ALL
SET EXCLUSIVE OFF

PUBLIC pcTraza
pcTraza = ADDBS(pcBase) + "d\traza_triggers.txt"
USE (ADDBS(pcBase) + "d\p") SHARED
LOCATE FOR num = "P4"
= STRTOFILE("-- DELETE P4" + CHR(13) + CHR(10), pcTraza, .T.)
DELETE
UNLOCK
= STRTOFILE("-- RECALL P4" + CHR(13) + CHR(10), pcTraza, .T.)
RECALL
UNLOCK
= STRTOFILE("-- REPLACE dato P4" + CHR(13) + CHR(10), pcTraza, .T.)
REPLACE dato WITH "CAMBIADO"
UNLOCK
= STRTOFILE("-- REPLACE num P5 -> P9" + CHR(13) + CHR(10), pcTraza, .T.)
LOCATE FOR num = "P5"
REPLACE num WITH "P9"
UNLOCK
CLOSE ALL
= Resultado("d", "despues de DELETE/RECALL P4, REPLACE dato P4 y num P5->P9")

* ------------------------------------------- a: DELETE de P2 (diferencial)
USE (ADDBS(pcBase) + "a\p") SHARED
LOCATE FOR num = "P2"
DELETE
UNLOCK
CLOSE ALL
= Resultado("a", "despues de DELETE P2")

* ------------------------------------------- c: DELETE de P3 con marcas
lnN = 0
USE (ADDBS(pcBase) + "c\p") SHARED
LOCATE FOR num = "P3"
= Marca(@lnN, "delete_p3")
DELETE
= Marca(@lnN, "unlock")
UNLOCK
= Marca(@lnN, "fin")
CLOSE ALL
= Resultado("c", "despues de DELETE P3")

= STRTOFILE("FIN" + CHR(13) + CHR(10), ADDBS(pcBase) + "resultado.txt", .T.)
ON ERROR
MESSAGEBOX("8_ri terminado")

* ------------------------------------------------------------------------

PROCEDURE Copiar(tcDestino)
    LOCAL lcOrigen, lcDestino, laArch[1], lnK
    lcOrigen = ADDBS(pcBase) + "base\"
    lcDestino = ADDBS(pcBase) + tcDestino + "\"
    MKDIR (lcDestino)
    FOR lnK = 1 TO ADIR(laArch, lcOrigen + "*.*")
        COPY FILE (lcOrigen + laArch[lnK, 1]) TO (lcDestino + laArch[lnK, 1])
    ENDFOR
ENDPROC

PROCEDURE Marca(tnN, tcNombre)
    tnN = tnN + 1
    = STRTOFILE(tcNombre, ADDBS(pcBase) + "marca_" + TRANSFORM(tnN) + "_" + tcNombre + ".txt")
ENDPROC

* Una línea por registro de las tres tablas de la copia: tabla, recno,
* borrado y valores.
PROCEDURE Resultado(tcCopia, tcTitulo)
    LOCAL lcTabla, lcSalida, lnSel, lnK, laTablas[3]
    laTablas[1] = "p"
    laTablas[2] = "h1"
    laTablas[3] = "h2"
    lnSel = SELECT()
    lcSalida = ADDBS(pcBase) + "resultado.txt"
    = STRTOFILE("== " + tcCopia + ": " + tcTitulo + CHR(13) + CHR(10), lcSalida, .T.)
    FOR lnK = 1 TO 3
        lcTabla = laTablas[lnK]
        SELECT 0
        USE (ADDBS(pcBase) + tcCopia + "\" + lcTabla) SHARED AGAIN ALIAS ver
        SCAN
            = STRTOFILE(lcTabla + " " + TRANSFORM(RECNO()) + " " + ;
                IIF(DELETED(), "*", " ") + " " + num + " " + ;
                TRANSFORM(EVALUATE(FIELD(2))) + CHR(13) + CHR(10), lcSalida, .T.)
        ENDSCAN
        USE IN ver
    ENDFOR
    SELECT (lnSel)
ENDPROC
