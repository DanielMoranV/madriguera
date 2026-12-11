* Experimento de la fase 6: qué bloqueos toma VFP 9 y dónde.
*
* Crea una base de datos BLQ con una tabla BLQ (300 registros, un tag y un
* memo), como las de Sisclin, y la abre compartida. Luego pasa por una serie
* de estados (RLOCK de varios registros, cabecera, FLOCK, REPLACE, memos y
* altas dentro de una transacción, apertura exclusiva...). En cada uno:
*
*   1. escribe lcBase\estado.txt con "N|nombre|descripción";
*   2. espera a que exista lcBase\listo_N.txt (lo crea docs/vfp/6_bloqueos.py
*      desde Linux, después de sondear qué rangos de bytes están bloqueados);
*   3. deshace el estado y pasa al siguiente.
*
* Al final escribe "fin" en estado.txt.
*
* Uso: primero, en Linux, arrancar docs/vfp/6_bloqueos.py (espera los
* estados). Después, desde VFP 9:  DO 6_bloqueos.prg  (borrar antes un
* 6_bloqueos.fxp viejo). Ajustar lcBase. La carpeta debe existir y estar
* vacía. Si Linux no responde en 5 minutos, el programa se detiene.

LOCAL lcBase, lnI
PRIVATE pcBase
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6b"
pcBase = lcBase

SET SAFETY OFF
SET EXCLUSIVE OFF
SET DELETED OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 1
SET COLLATE TO "MACHINE"
CLOSE ALL

* ---------------------------------------------------------------- base
CREATE DATABASE (ADDBS(lcBase) + "BLQ")
CREATE TABLE (ADDBS(lcBase) + "BLQ") (id I, c C(10), m M)
FOR lnI = 1 TO 300
    INSERT INTO BLQ VALUES (lnI, "R" + TRANSFORM(lnI, "@L 999999"), "")
ENDFOR
INDEX ON c TAG c
CLOSE ALL

OPEN DATABASE (ADDBS(lcBase) + "BLQ") SHARED
USE (ADDBS(lcBase) + "BLQ") SHARED
= Estado(1, "abierta", "USE SHARED, sin bloqueos")

GO 1
= RLOCK()
= Estado(2, "rlock1", "RLOCK() del registro 1")
UNLOCK

GO 2
= RLOCK()
= Estado(3, "rlock2", "RLOCK() del registro 2")
UNLOCK

GO 300
= RLOCK()
= Estado(4, "rlock300", "RLOCK() del registro 300")
UNLOCK

= RLOCK("1,2,300", "BLQ")
= Estado(5, "rlock_varios", "RLOCK('1,2,300') con MULTILOCKS")
UNLOCK

= RLOCK("0", "BLQ")
= Estado(6, "cabecera", "RLOCK('0'): la cabecera")
UNLOCK

= FLOCK()
= Estado(7, "flock", "FLOCK()")
UNLOCK

* Un REPLACE sin transacción: ¿se queda el bloqueo automático?
GO 7
REPLACE c WITH "AUTO7"
= Estado(8, "replace_auto", "REPLACE sin transacción, puntero en el registro 7")
GO 8
UNLOCK

BEGIN TRANSACTION
GO 5
REPLACE c WITH "ZZ5"
= Estado(9, "trans_replace", "REPLACE de un campo indexado del 5 en una transacción")
ROLLBACK

BEGIN TRANSACTION
GO 6
REPLACE m WITH REPLICATE("memo ", 50)
= Estado(10, "trans_memo", "REPLACE de un memo del 6 en una transacción")
ROLLBACK

BEGIN TRANSACTION
APPEND BLANK
= Estado(11, "trans_append", "APPEND BLANK en una transacción")
ROLLBACK

BEGIN TRANSACTION
INSERT INTO BLQ (id, c, m) VALUES (999, "NUEVO", "memo nuevo")
= Estado(12, "trans_insert", "INSERT con memo en una transacción")
ROLLBACK

BEGIN TRANSACTION
GO 9
DELETE
= Estado(13, "trans_delete", "DELETE del 9 en una transacción")
ROLLBACK

USE
CLOSE DATABASES
OPEN DATABASE (ADDBS(lcBase) + "BLQ") EXCLUSIVE
USE (ADDBS(lcBase) + "BLQ") EXCLUSIVE
= Estado(14, "exclusiva", "OPEN DATABASE y USE EXCLUSIVE")
CLOSE ALL

= STRTOFILE("fin", ADDBS(lcBase) + "estado.txt")
? "Listo."

* Anuncia el estado y espera a que Linux lo haya sondeado.
PROCEDURE Estado(tnN, tcNombre, tcDescripcion)
    LOCAL lnInicio
    = STRTOFILE(TRANSFORM(tnN) + "|" + tcNombre + "|" + tcDescripcion, ;
        ADDBS(pcBase) + "estado.txt")
    lnInicio = SECONDS()
    DO WHILE !FILE(ADDBS(pcBase) + "listo_" + TRANSFORM(tnN) + ".txt")
        = INKEY(0.3, "H")
        IF SECONDS() - lnInicio > 300
            ? "Linux no respondió en el estado " + TRANSFORM(tnN)
            CANCEL
        ENDIF
    ENDDO
ENDPROC
