* Experimento de la fase 6: VFP 9 y Madriguera escriben a la vez en la misma
* tabla. Si los dos se bloquean igual, no se pierde ninguna escritura.
*
* Crea una base de datos CON con una tabla CON de 200 registros:
*
*   id    I autoincremental (tag candidato): las altas de los dos lo comparten
*   codv  C(10), cntv N(8), mv M   solo los escribe VFP
*   codm  C(10), cntm N(8), mm M   solo los escribe Madriguera
*   tags  id, codv, codm y cntv (cada incremento de VFP mueve una clave)
*
* Copia el estado inicial a lcBase\base y crea lcBase\listo.txt, que es la
* señal para docs/vfp/6_convivencia.py en Linux. Durante 60 segundos hace,
* al azar sobre los registros que conoce:
*
*   40 %  REPLACE cntv WITH cntv + 1
*   15 %  REPLACE codv con un valor nuevo
*   15 %  INSERT de un registro nuevo (codv = "VA" + n)
*   15 %  REPLACE mv con un texto nuevo
*   15 %  REPLACE de cntv y codv a la vez
*
* con el bloqueo automático de VFP (sin RLOCK explícito), como un programa
* normal. Anota cada operación hecha en lcBase\vfp_ops.txt y los errores en
* lcBase\vfp_errores.txt. Al acabar crea fin_vfp.txt, espera fin_linux.txt
* y comprueba con SEEK que cada registro se encuentra por cada tag
* (lcBase\vfp_comprobacion.txt).
*
* Uso: arrancar antes docs/vfp/6_convivencia.py en Linux. Después, desde VFP
* 9:  DO 6_convivencia.prg  (borrar antes un 6_convivencia.fxp viejo).
* Ajustar lcBase. La carpeta debe existir y estar vacía.
*
* Si VFP se cae, lo último que hizo queda en %TEMP%\6_convivencia_vfp.txt
* (local, sin red): una línea por operación, escrita antes de hacerla.

LOCAL lcBase, lnI, lnFin, lnOp, lnRec, lnN, lnSemilla, lcLog, lcErr, lcTraza
LOCAL lnTotal, lnMal, lcTag, lcClave, lnInicio, lcLinea, llBien
PRIVATE pnError, pcError
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6o"

SET SAFETY OFF
SET EXCLUSIVE OFF
SET DELETED OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 10 SECONDS
SET COLLATE TO "MACHINE"
SET HOURS TO 24
CLOSE ALL
MKDIR (ADDBS(lcBase) + "base")

* ---------------------------------------------------------------- tabla
CREATE DATABASE (ADDBS(lcBase) + "CON")
CREATE TABLE (ADDBS(lcBase) + "CON") (id I AUTOINC, ;
    codv C(10), cntv N(8), mv M, codm C(10), cntm N(8), mm M)
FOR lnI = 1 TO 200
    INSERT INTO CON (codv, cntv, mv, codm, cntm, mm) VALUES ;
        ("V" + TRANSFORM(lnI, "@L 999999"), 0, "", ;
        "M" + TRANSFORM(lnI, "@L 999999"), 0, "")
ENDFOR
INDEX ON id TAG id CANDIDATE
INDEX ON codv TAG codv
INDEX ON codm TAG codm
INDEX ON cntv TAG cntv
CLOSE ALL
COPY FILE (ADDBS(lcBase) + "CON.*") TO (ADDBS(lcBase) + "base\CON.*")

OPEN DATABASE (ADDBS(lcBase) + "CON") SHARED
USE (ADDBS(lcBase) + "CON") SHARED
= STRTOFILE("listo", ADDBS(lcBase) + "listo.txt")

* ------------------------------------------------------- 60 s de escritura
lcLog = ""
lcErr = ""
lnSemilla = 2468
lnN = 0
lnFin = SECONDS() + 60
lcTraza = ADDBS(GETENV("TEMP")) + "6_convivencia_vfp.txt"
= STRTOFILE(TTOC(DATETIME(), 3) + " inicio" + CHR(13) + CHR(10), lcTraza)
ON ERROR DO Error WITH ERROR(), MESSAGE()
DO WHILE SECONDS() < lnFin
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    lnOp = MOD(lnSemilla, 100)
    lnRec = 1 + MOD(INT(lnSemilla / 100), RECCOUNT())
    lnN = lnN + 1
    = STRTOFILE(TRANSFORM(SECONDS(), "99999.999") + " " + TRANSFORM(lnN) + ;
        " op " + TRANSFORM(lnOp) + " rec " + TRANSFORM(lnRec) + CHR(13) + CHR(10), lcTraza, 1)
    pnError = 0
    DO CASE
    CASE lnOp < 40
        GO lnRec
        REPLACE cntv WITH cntv + 1
        lcLinea = "cntv|" + TRANSFORM(lnRec)
    CASE lnOp < 55
        GO lnRec
        REPLACE codv WITH "VC" + TRANSFORM(lnN, "@L 99999999")
        lcLinea = "codv|" + TRANSFORM(lnRec) + "|" + codv
    CASE lnOp < 70
        INSERT INTO CON (codv, cntv) VALUES ("VA" + TRANSFORM(lnN, "@L 99999999"), 0)
        lcLinea = "alta|" + TRANSFORM(RECNO()) + "|" + codv + "|" + TRANSFORM(id)
    CASE lnOp < 85
        GO lnRec
        REPLACE mv WITH "V " + TRANSFORM(lnN) + " " + REPLICATE("v", MOD(lnN, 300))
        lcLinea = "mv|" + TRANSFORM(lnRec) + "|" + TRANSFORM(lnN)
    OTHERWISE
        GO lnRec
        REPLACE cntv WITH cntv + 1, codv WITH "VD" + TRANSFORM(lnN, "@L 99999999")
        lcLinea = "cntv_codv|" + TRANSFORM(lnRec) + "|" + codv
    ENDCASE
    * Se suelta el bloqueo automático, como al mover el puntero.
    UNLOCK
    IF pnError = 0
        lcLog = lcLog + lcLinea + CHR(13) + CHR(10)
    ELSE
        lcErr = lcErr + TRANSFORM(lnN) + "|" + lcLinea + "|" + ;
            TRANSFORM(pnError) + "|" + pcError + CHR(13) + CHR(10)
    ENDIF
ENDDO
ON ERROR
= STRTOFILE(lcLog, ADDBS(lcBase) + "vfp_ops.txt")
= STRTOFILE(lcErr, ADDBS(lcBase) + "vfp_errores.txt")
= STRTOFILE("fin", ADDBS(lcBase) + "fin_vfp.txt")

* ---------------------------------------- esperar a Linux y comprobar SEEK
lnInicio = SECONDS()
DO WHILE !FILE(ADDBS(lcBase) + "fin_linux.txt")
    = INKEY(0.5, "H")
    IF SECONDS() - lnInicio > 600
        ? "Linux no terminó"
        CANCEL
    ENDIF
ENDDO
USE
USE (ADDBS(lcBase) + "CON") SHARED
lcLog = "registros " + TRANSFORM(RECCOUNT()) + CHR(13) + CHR(10)
lnMal = 0
FOR lnI = 1 TO 4
    lcTag = GETWORDNUM("id codv codm cntv", lnI)
    SET ORDER TO TAG (lcTag)
    lnTotal = 0
    SCAN
        lnTotal = lnTotal + 1
    ENDSCAN
    lcLog = lcLog + lcTag + " recorre " + TRANSFORM(lnTotal) + CHR(13) + CHR(10)
    SET ORDER TO
    SCAN
        lnRec = RECNO()
        SET ORDER TO TAG (lcTag)
        lcClave = EVALUATE(lcTag)
        * La clave está y, entre las iguales, también este registro.
        llBien = SEEK(lcClave)
        IF llBien
            LOCATE REST WHILE EVALUATE(lcTag) = lcClave FOR RECNO() = lnRec
            llBien = FOUND()
        ENDIF
        IF !llBien
            lnMal = lnMal + 1
            lcLog = lcLog + lcTag + " no encuentra el registro " + ;
                TRANSFORM(lnRec) + CHR(13) + CHR(10)
        ENDIF
        SET ORDER TO
        GO lnRec
    ENDSCAN
ENDFOR
lcLog = lcLog + "fallos " + TRANSFORM(lnMal) + CHR(13) + CHR(10)
= STRTOFILE(lcLog, ADDBS(lcBase) + "vfp_comprobacion.txt")
CLOSE ALL
? "Listo."

PROCEDURE Error(tnError, tcMensaje)
    pnError = tnError
    pcError = tcMensaje
ENDPROC
