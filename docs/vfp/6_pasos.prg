* Experimento de la fase 6, por turnos: VFP 9 y Madriguera escriben
* alternándose en la misma tabla, abierta compartida por VFP todo el tiempo.
*
* Sirve para encontrar el paso exacto en que VFP deja de entender el índice
* que escribe Madriguera (la prueba de convivencia al azar tumbó a VFP).
*
* Crea la base CON con la tabla CON (200 registros, tags id, codv, codm,
* cntv), como 6_convivencia.prg, la abre compartida y, para cada paso N:
*
*   1. hace una escritura (rota entre REPLACE cntv, REPLACE codv, INSERT y
*      REPLACE mv) y la anota en lcBase\pasos_vfp.txt (al momento: si VFP se
*      cae, queda la última);
*   2. escribe lcBase\turno.txt con N y espera lcBase\linux_N.txt, que crea
*      docs/vfp/6_pasos.py después de copiar los archivos y hacer una
*      escritura con Madriguera;
*   3. busca con SEEK, por cada tag, la clave que acaba de escribir cada uno
*      (obliga a VFP a leer las páginas del índice que tocó Madriguera) y
*      anota lo que encuentra;
*   4. cada 10 pasos recorre cada tag entero y cuenta las entradas.
*
* Uso: arrancar antes docs/vfp/6_pasos.py en Linux. Desde VFP 9:
* DO 6_pasos.prg (borrar antes un 6_pasos.fxp viejo). Ajustar lcBase. La
* carpeta debe existir y estar vacía.

LOCAL lnI, lnRec, lnPaso, lcLinea, lcTag, lnTotal, lnInicio, lcClave, lnT
PRIVATE pcBase
pcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6d"

SET SAFETY OFF
SET EXCLUSIVE OFF
SET DELETED OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 10 SECONDS
SET COLLATE TO "MACHINE"
SET EXACT OFF
CLOSE ALL
MKDIR (ADDBS(pcBase) + "base")

CREATE DATABASE (ADDBS(pcBase) + "CON")
CREATE TABLE (ADDBS(pcBase) + "CON") (id I AUTOINC, ;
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
COPY FILE (ADDBS(pcBase) + "CON.*") TO (ADDBS(pcBase) + "base\CON.*")

OPEN DATABASE (ADDBS(pcBase) + "CON") SHARED
USE (ADDBS(pcBase) + "CON") SHARED

FOR lnPaso = 1 TO 150
    * ---------------------------------------------- 1. escritura de VFP
    lnRec = 1 + MOD(lnPaso * 37, RECCOUNT())
    SET ORDER TO
    DO CASE
    CASE MOD(lnPaso, 4) = 1
        GO lnRec
        REPLACE cntv WITH cntv + 1
        lcLinea = "cntv|" + TRANSFORM(lnRec) + "|" + TRANSFORM(cntv)
    CASE MOD(lnPaso, 4) = 2
        GO lnRec
        REPLACE codv WITH "VP" + TRANSFORM(lnPaso, "@L 99999999")
        lcLinea = "codv|" + TRANSFORM(lnRec) + "|" + codv
    CASE MOD(lnPaso, 4) = 3
        INSERT INTO CON (codv, cntv) VALUES ("VA" + TRANSFORM(lnPaso, "@L 99999999"), 0)
        lcLinea = "alta|" + TRANSFORM(RECNO()) + "|" + codv + "|" + TRANSFORM(id)
    OTHERWISE
        GO lnRec
        REPLACE mv WITH "V " + TRANSFORM(lnPaso) + " " + REPLICATE("v", lnPaso * 3)
        lcLinea = "mv|" + TRANSFORM(lnRec)
    ENDCASE
    UNLOCK
    = Anotar(TRANSFORM(lnPaso) + "|vfp|" + lcLinea)

    * ------------------------------------- 2. turno de Madriguera
    = STRTOFILE(TRANSFORM(lnPaso), ADDBS(pcBase) + "turno.txt")
    lnInicio = SECONDS()
    DO WHILE !FILE(ADDBS(pcBase) + "linux_" + TRANSFORM(lnPaso) + ".txt")
        = INKEY(0.2, "H")
        IF SECONDS() - lnInicio > 300
            = Anotar("Linux no respondió en el paso " + TRANSFORM(lnPaso))
            CANCEL
        ENDIF
    ENDDO
    = Anotar(TRANSFORM(lnPaso) + "|madriguera|" + ;
        FILETOSTR(ADDBS(pcBase) + "linux_" + TRANSFORM(lnPaso) + ".txt"))

    * ---------------------- 3. VFP busca lo que escribieron los dos
    FOR lnT = 1 TO 4
        lcTag = GETWORDNUM("id codv codm cntv", lnT)
        SET ORDER TO TAG (lcTag)
        GO BOTTOM
        lcClave = EVALUATE(lcTag)
        = Anotar(TRANSFORM(lnPaso) + "|seek|" + lcTag + "|ultimo " + ;
            TRANSFORM(RECNO()) + "|" + IIF(SEEK(lcClave), "ok", "NO"))
    ENDFOR
    SET ORDER TO TAG codm
    = Anotar(TRANSFORM(lnPaso) + "|seek|codm|madriguera|" + ;
        IIF(SEEK("MP" + TRANSFORM(lnPaso, "@L 99999999")) OR ;
        SEEK("MA" + TRANSFORM(lnPaso, "@L 99999999")) OR ;
        MOD(lnPaso, 2) = 1, "ok", "NO"))
    SET ORDER TO

    * ------------------------------------------ 4. recorrido completo
    IF MOD(lnPaso, 10) = 0
        FOR lnT = 1 TO 4
            lcTag = GETWORDNUM("id codv codm cntv", lnT)
            SET ORDER TO TAG (lcTag)
            COUNT TO lnTotal
            = Anotar(TRANSFORM(lnPaso) + "|recorre|" + lcTag + "|" + ;
                TRANSFORM(lnTotal) + " de " + TRANSFORM(RECCOUNT()))
        ENDFOR
        SET ORDER TO
    ENDIF
ENDFOR
= STRTOFILE("fin", ADDBS(pcBase) + "turno.txt")
CLOSE ALL
? "Listo."

PROCEDURE Anotar(tcLinea)
    = STRTOFILE(tcLinea + CHR(13) + CHR(10), ADDBS(pcBase) + "pasos_vfp.txt", 1)
ENDPROC
