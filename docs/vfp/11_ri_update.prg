* Experimento de la fase 11: cambio de la clave de un padre con el trigger
* de update en cascada del asistente RI de VFP 9.
*
* El código RI (ri_codigo.prg) es el mismo de la fase 8: lo genera
* Madriguera (crates/madriguera/tests/ri_real.rs, prueba ignorada
* volcar_ri_del_experimento) con cascadas de delete y de update de P a H1 y
* H2 por NUM.
*
* Prepara en lcBase\base un DBC RID con:
*   P  (NUM C(10), DATO C(10)), tag NUM; 5 padres P1..P5
*   H1 (NUM C(10), LIN N(3)),   tag NUM; 3 hijos por padre + uno ya borrado de P2
*   H2 (NUM C(10), LIN N(3)),   tags NUM y NUMLIN (num+STR(lin,3), compuesto
*                               como el de sc0016); 2 hijos por padre
* con los triggers __ri_delete_p() y __ri_update_p(), y lo copia a:
*   a  REPLACE num WITH "P7" en P2 (para el diferencial con Madriguera, que
*      hará lo mismo sobre b).
*   b  sin tocar: la usa Madriguera.
*   c  REPLACE num WITH "P8" en P3, con marcas para Process Monitor.
*   d  sin trigger de delete: DELETE de P4 (los hijos siguen vivos) y luego
*      REPLACE num WITH "P9" en P4 borrado, con el trigger de update: ¿se
*      propaga desde un padre borrado?
*
* Uso (en Windows):
*   1. Process Monitor: Filter > Process Name is vfp9.exe (Include) y
*      Path contains dif11 (Include). Options > Enable Advanced Output.
*      Vaciar la captura (Ctrl+X).
*   2. Borrar 11_ri_update.fxp si existe y DO 11_ri_update.prg desde VFP 9.
*   3. Al terminar: File > Save > All events, CSV, a lcBase\traza.csv.
*   4. Copiar lcBase\resultado.txt en el informe.

LOCAL lnI, lnJ, lnN
PRIVATE pcBase
pcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif11"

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
INDEX ON num + STR(lin, 3) TAG numlin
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

* ------------------------------------------- a: clave de P2 -> P7 (diferencial)
SET EXCLUSIVE OFF
USE (ADDBS(pcBase) + "a\p") SHARED
LOCATE FOR num = "P2"
REPLACE num WITH "P7"
UNLOCK
CLOSE ALL
= Resultado("a", "despues de REPLACE num P2 -> P7")

* ------------------------------------------- c: clave de P3 -> P8 con marcas
lnN = 0
USE (ADDBS(pcBase) + "c\p") SHARED
LOCATE FOR num = "P3"
= Marca(@lnN, "replace_p3")
REPLACE num WITH "P8"
= Marca(@lnN, "unlock")
UNLOCK
= Marca(@lnN, "fin")
CLOSE ALL
= Resultado("c", "despues de REPLACE num P3 -> P8")

* ------------------------------------------- d: padre borrado
SET EXCLUSIVE ON
OPEN DATABASE (ADDBS(pcBase) + "d\rid") EXCLUSIVE
DELETE TRIGGER ON p FOR DELETE
CLOSE DATABASES ALL
SET EXCLUSIVE OFF
USE (ADDBS(pcBase) + "d\p") SHARED
LOCATE FOR num = "P4"
DELETE
UNLOCK
REPLACE num WITH "P9"
UNLOCK
CLOSE ALL
= Resultado("d", "sin trigger de delete: DELETE P4 y REPLACE num P4 -> P9")

= STRTOFILE("FIN" + CHR(13) + CHR(10), ADDBS(pcBase) + "resultado.txt", .T.)
ON ERROR
MESSAGEBOX("11_ri_update terminado")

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
