* Experimento de la fase 5c (altas): qué escribe VFP 9 al añadir registros.
*
* Crea una tabla libre ALT vacía con todos los tipos que Madriguera escribe,
* campos NULL, un autoincremental, memos y cinco tags, y le hace 40 altas de
* formas distintas. Tras cada una guarda una copia del DBF, el CDX y el FPT:
*
*   lcBase\base\ALT.DBF, .CDX, .FPT   estado inicial (sin registros)
*   lcBase\snap\NNN.DBF, .CDX, .FPT   tras cada alta
*   lcBase\ops.txt                    una línea por paso: paso|forma|valores
*
* Lo que se quiere ver: los bytes de un campo en blanco de cada tipo y de
* _NullFlags; el contador de registros, la fecha y el 0x1A final; el siguiente
* valor del autoincremental en la cabecera; los memos de un registro nuevo; y
* las claves que se insertan en los tags (también las de campos en blanco).
*
* Formas de alta:
*   todo     INSERT con todos los campos
*   parcial  INSERT solo con c y n (el resto en blanco, SET NULL OFF)
*   blanco   APPEND BLANK
*   nulos    INSERT con .NULL. en los campos que lo admiten
*   nullon   INSERT con SET NULL ON sin nombrar los campos NULL (quedan
*            NULL); los demás hay que darlos, o VFP da el error 1581
*   memos    INSERT con memo de texto y binario
*
* En ops.txt, b (B(2)) se anota con 2 decimales, pero VFP guarda el double
* sin redondear: 5c_altas.py toma el valor exacto del DBF de VFP.
*
* Uso, desde VFP 9:  DO 5c_altas.prg  (borrar antes un 5c_altas.fxp viejo:
* VFP lo ejecuta en lugar del .prg). Ajustar lcBase. La carpeta debe existir
* y estar vacía. Después, en Linux: docs/vfp/5c_altas.py.

LOCAL lcBase, lnI, lnSemilla, lcForma, lcPaso, lcC, lnN, ldD, ltT
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif5ca"

SET SAFETY OFF
SET EXCLUSIVE ON
SET DELETED OFF
SET TALK OFF
SET NULL OFF
SET COLLATE TO "MACHINE"
SET HOURS TO 24
SET BLOCKSIZE TO 64
CLOSE ALL
MKDIR (ADDBS(lcBase) + "base")
MKDIR (ADDBS(lcBase) + "snap")

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcBase) + "ALT") FREE ( ;
    id I AUTOINC NEXTVALUE 100 STEP 5, ;
    c C(10), n N(8,2), f F(10,3), i I, b B(2), y Y, d D, t T, l L, ;
    m M, mb M NOCPTRANS, ;
    cn C(5) NULL, nn N(5) NULL, dn D NULL, ln L NULL)
INDEX ON id TAG id CANDIDATE
INDEX ON c TAG c
INDEX ON n TAG n
INDEX ON d TAG d
INDEX ON UPPER(cn) TAG cn
USE
COPY FILE (ADDBS(lcBase) + "ALT.DBF") TO (ADDBS(lcBase) + "base\ALT.DBF")
COPY FILE (ADDBS(lcBase) + "ALT.CDX") TO (ADDBS(lcBase) + "base\ALT.CDX")
COPY FILE (ADDBS(lcBase) + "ALT.FPT") TO (ADDBS(lcBase) + "base\ALT.FPT")

* ------------------------------------------------------------------ 40 altas
lnSemilla = 31337
FOR lnI = 1 TO 40
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    lcC = CHR(65 + MOD(lnSemilla, 26)) + CHR(97 + MOD(INT(lnSemilla / 26), 26)) + ;
        TRANSFORM(MOD(lnSemilla, 9999), "@L 9999")
    lnN = MOD(lnSemilla, 1000000) / 100 - 5000
    ldD = DATE(2000, 1, 1) + MOD(lnSemilla, 9000)
    ltT = DATETIME(2020, 1, 1, 0, 0, 0) + MOD(lnSemilla, 100000000)
    lcForma = ICASE(lnI % 6 = 1, "todo", lnI % 6 = 2, "parcial", ;
        lnI % 6 = 3, "blanco", lnI % 6 = 4, "nulos", lnI % 6 = 5, "nullon", "memos")
    USE (ADDBS(lcBase) + "ALT") EXCLUSIVE
    DO CASE
    CASE lcForma = "todo"
        INSERT INTO ALT (c, n, f, i, b, y, d, t, l, cn, nn, dn, ln) VALUES ( ;
            lcC, lnN, lnN / 7, INT(lnN), lnN / 3, NTOM(lnN), ldD, ltT, ;
            lnI % 2 = 0, LEFT(lcC, 5), INT(lnN / 100), ldD, .T.)
        = Anotar(lcBase, lnI, lcForma, "c=" + lcC + "|n=" + Num(lnN, 2) + ;
            "|f=" + Num(lnN / 7, 3) + "|i=" + TRANSFORM(INT(lnN)) + ;
            "|b=" + Num(lnN / 3, 2) + "|y=" + Num(lnN, 4) + "|d=" + Fec(ldD) + ;
            "|t=" + TTOC(ltT, 3) + "|l=" + IIF(lnI % 2 = 0, "T", "F") + ;
            "|cn=" + LEFT(lcC, 5) + "|nn=" + TRANSFORM(INT(lnN / 100)) + ;
            "|dn=" + Fec(ldD) + "|ln=T")
    CASE lcForma = "parcial"
        INSERT INTO ALT (c, n) VALUES (lcC, lnN)
        = Anotar(lcBase, lnI, lcForma, "c=" + lcC + "|n=" + Num(lnN, 2))
    CASE lcForma = "blanco"
        APPEND BLANK
        = Anotar(lcBase, lnI, lcForma, "")
    CASE lcForma = "nulos"
        INSERT INTO ALT (c, cn, nn, dn, ln) VALUES (lcC, .NULL., .NULL., .NULL., .NULL.)
        = Anotar(lcBase, lnI, lcForma, "c=" + lcC + "|cn=NULL|nn=NULL|dn=NULL|ln=NULL")
    CASE lcForma = "nullon"
        SET NULL ON
        INSERT INTO ALT (c, n, f, i, b, y, d, t, l, m, mb) VALUES ( ;
            lcC, 0, 0, 0, 0, NTOM(0), {}, {/:}, .F., "", "")
        SET NULL OFF
        = Anotar(lcBase, lnI, lcForma, "c=" + lcC + "|n=0.00|f=0.000|i=0" + ;
            "|b=0.00|y=0.0000|d=|t=|l=F|m=|mb=")
    OTHERWISE
        INSERT INTO ALT (c, m, mb) VALUES (lcC, "memo " + lcC + CHR(13) + CHR(10) + ;
            REPLICATE("x", lnI * 3), CHR(0) + CHR(1) + CHR(255))
        = Anotar(lcBase, lnI, lcForma, "c=" + lcC + "|m=memo " + lcC + ;
            "\r\n" + REPLICATE("x", lnI * 3) + "|mb=\x00\x01\xff")
    ENDCASE
    USE
    lcPaso = ADDBS(lcBase) + "snap\" + TRANSFORM(lnI, "@L 999")
    COPY FILE (ADDBS(lcBase) + "ALT.DBF") TO (lcPaso + ".DBF")
    COPY FILE (ADDBS(lcBase) + "ALT.CDX") TO (lcPaso + ".CDX")
    COPY FILE (ADDBS(lcBase) + "ALT.FPT") TO (lcPaso + ".FPT")
ENDFOR

? "Listo. 40 pasos en " + ADDBS(lcBase) + "snap"

* Una línea de ops.txt: paso|forma|campo=valor|...
PROCEDURE Anotar(tcBase, tnPaso, tcForma, tcValores)
    = STRTOFILE(TRANSFORM(tnPaso) + "|" + tcForma + ;
        IIF(EMPTY(tcValores), "", "|" + tcValores) + CHR(13) + CHR(10), ;
        ADDBS(tcBase) + "ops.txt", 1)
ENDPROC

FUNCTION Num(tnN, tnDec)
    RETURN ALLTRIM(STR(tnN, 20, tnDec))
ENDFUNC

FUNCTION Fec(tdD)
    RETURN TRANSFORM(DTOS(tdD), "@R 9999-99-99")
ENDFUNC
