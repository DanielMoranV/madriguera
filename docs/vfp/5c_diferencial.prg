* Prueba diferencial de la fase 5c (cambios de campos indexados): VFP real
* frente a Madriguera.
*
* 1. Crea en lcA una tabla libre DIFC de 300 registros con siete tags de
*    tipos distintos (carácter candidato, UPPER(), numérico, compuesto con
*    DTOS(), fecha-hora y entero), construidos con INDEX ON, y la copia byte a
*    byte a lcB.
* 2. VFP da de baja dos registros y hace 300 REPLACE deterministas en lcA,
*    escribe la lista en lcBase\ops.txt y guarda el CDX tras cada operación
*    en lcBase\snap\NNN.CDX (y el estado inicial en lcBase\base). Madriguera
*    hará lo mismo en lcB con docs/vfp/5c_diferencial.sh, que compara paso a
*    paso y dice el primero que difiere.
* 3. Al comparar, DIFC.DBF debe ser idéntico y DIFC.CDX también, salvo la
*    cola sin usar de los nodos interiores, donde VFP deja restos de memoria.
*    El mismo día: la cabecera del DBF guarda la fecha.
*
* Casos: claves nuevas que parten hojas y nodos, claves repetidas (la de
* otro registro), dos campos indexados en el mismo REPLACE, números
* negativos, fechas y fechas-hora, y cambios en registros borrados.
*
* Uso, desde VFP 9:  DO 5c_diferencial.prg
* Ajustar lcBase. lcBase debe existir y estar vacía.

LOCAL lcBase, lcA, lcB, lnI, lnSemilla, lnRec, lnOtro, lnTipo
LOCAL lcCampos, lcValores, lcNom, lcCod, lnImp, ldFec, ltFh, lnEnt, lnPaso
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif5c3"
lcA = ADDBS(lcBase) + "A"
lcB = ADDBS(lcBase) + "B"

SET SAFETY OFF
SET EXCLUSIVE ON
SET DELETED OFF
SET TALK OFF
SET COLLATE TO "MACHINE"
SET HOURS TO 24
CLOSE ALL
MKDIR (lcA)
MKDIR (lcB)
MKDIR (ADDBS(lcBase) + "base")
MKDIR (ADDBS(lcBase) + "snap")

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcA) + "DIFC") FREE ;
    (cod C(8), nom C(40), imp N(12,2), fec D, fh T, ent I, nota C(10))
lnSemilla = 4242
FOR lnI = 1 TO 300
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    INSERT INTO DIFC VALUES ("C" + TRANSFORM(lnI, "@L 9999999"), ;
        Nombre(lnSemilla), MOD(lnSemilla, 1000000) / 100 - 5000, ;
        DATE(2000, 1, 1) + MOD(lnSemilla, 9000), ;
        DATETIME(2020, 1, 1, 0, 0, 0) + MOD(lnSemilla, 100000000), ;
        MOD(lnSemilla, 200000) - 100000, "x")
ENDFOR
INDEX ON cod TAG cod CANDIDATE
INDEX ON UPPER(nom) TAG nom
INDEX ON imp TAG imp
INDEX ON DTOS(fec) + cod TAG fec
INDEX ON fh TAG fh
INDEX ON ent TAG ent
USE
COPY FILE (ADDBS(lcA) + "DIFC.DBF") TO (ADDBS(lcB) + "DIFC.DBF")
COPY FILE (ADDBS(lcA) + "DIFC.CDX") TO (ADDBS(lcB) + "DIFC.CDX")
COPY FILE (ADDBS(lcA) + "DIFC.DBF") TO (ADDBS(lcBase) + "base\DIFC.DBF")
COPY FILE (ADDBS(lcA) + "DIFC.CDX") TO (ADDBS(lcBase) + "base\DIFC.CDX")

* ------------------------------------------------- cambios hechos por VFP
* ops.txt: una línea por operación, recno|campo=valor|campo=valor..., con los
* valores como los escribe la CLI de Madriguera; "borrar" para DELETE.
lnPaso = 0
FOR lnRec = 7 TO 8
    USE (ADDBS(lcA) + "DIFC") EXCLUSIVE
    GO lnRec
    DELETE
    USE
    lnPaso = lnPaso + 1
    = Foto(lcA, lcBase, lnPaso)
    = STRTOFILE(TRANSFORM(lnRec) + "|borrar" + CHR(13) + CHR(10), ;
        ADDBS(lcBase) + "ops.txt", 1)
ENDFOR

lnSemilla = 9999
FOR lnI = 1 TO 300
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    * Los primeros pasos tocan los registros borrados.
    lnRec = IIF(lnI <= 4, 7 + MOD(lnI, 2), 1 + MOD(lnSemilla, 300))
    lnOtro = 1 + MOD(INT(lnSemilla / 300), 300)
    lnTipo = MOD(lnI, 6)
    USE (ADDBS(lcA) + "DIFC") EXCLUSIVE
    IF MOD(lnI, 10) = 0
        * Clave repetida: la de otro registro.
        GO lnOtro
        lcNom = nom
        lnImp = imp
        ldFec = fec
        ltFh = fh
        lnEnt = ent
    ELSE
        lcNom = Nombre(lnSemilla)
        lnImp = MOD(lnSemilla, 1000000) / 100 - 5000
        ldFec = DATE(2000, 1, 1) + MOD(lnSemilla, 9000)
        ltFh = DATETIME(2020, 1, 1, 0, 0, 0) + MOD(lnSemilla, 100000000)
        lnEnt = MOD(lnSemilla, 200000) - 100000
    ENDIF
    lcCod = "N" + TRANSFORM(lnI, "@L 9999999")
    GO lnRec
    DO CASE
    CASE lnTipo = 0
        REPLACE nom WITH lcNom
        lcValores = "nom=" + RTRIM(lcNom)
    CASE lnTipo = 1
        REPLACE imp WITH lnImp
        lcValores = "imp=" + ALLTRIM(STR(lnImp, 12, 2))
    CASE lnTipo = 2
        REPLACE fec WITH ldFec
        lcValores = "fec=" + TRANSFORM(DTOS(ldFec), "@R 9999-99-99")
    CASE lnTipo = 3
        REPLACE fh WITH ltFh
        lcValores = "fh=" + TTOC(ltFh, 3)
    CASE lnTipo = 4
        REPLACE ent WITH lnEnt
        lcValores = "ent=" + TRANSFORM(lnEnt)
    OTHERWISE
        * Dos campos indexados en el mismo REPLACE.
        REPLACE cod WITH lcCod, nom WITH lcNom
        lcValores = "cod=" + lcCod + "|nom=" + RTRIM(lcNom)
    ENDCASE
    USE
    lnPaso = lnPaso + 1
    = Foto(lcA, lcBase, lnPaso)
    = STRTOFILE(TRANSFORM(lnRec) + "|" + lcValores + CHR(13) + CHR(10), ;
        ADDBS(lcBase) + "ops.txt", 1)
ENDFOR

? "Listo. Ahora docs/vfp/5c_diferencial.sh en Linux."

* Copia del CDX tras cada operación: lcBase\snap\NNN.CDX.
PROCEDURE Foto(tcA, tcBase, tnPaso)
    COPY FILE (ADDBS(tcA) + "DIFC.CDX") TO ;
        (ADDBS(tcBase) + "snap\" + TRANSFORM(tnPaso, "@L 999") + ".CDX")
ENDPROC

* Texto de 40 caracteres en mayúsculas y minúsculas, con espacios.
FUNCTION Nombre(tnN)
    RETURN CHR(65 + MOD(tnN, 26)) + CHR(97 + MOD(INT(tnN / 26), 26)) + ;
        CHR(97 + MOD(INT(tnN / 676), 26)) + " " + ;
        CHR(65 + MOD(INT(tnN / 17576), 26)) + ;
        LOWER(TRANSFORM(MOD(tnN, 99991), "@L 99999"))
ENDFUNC
