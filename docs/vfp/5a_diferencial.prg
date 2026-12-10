* Prueba diferencial de la fase 5a: VFP real frente a Madriguera.
*
* 1. Crea en lcA una tabla libre DIF con todos los tipos que escribe la
*    fase 5a, un índice y tres registros, y la copia byte a byte a lcB.
* 2. VFP hace en lcA los cambios de abajo. Madriguera hará los mismos en lcB
*    con docs/vfp/5a_diferencial.sh.
* 3. Al comparar, DIF.DBF de lcA y de lcB deben ser idénticos byte a byte
*    (el mismo día: la cabecera guarda la fecha de la última escritura).
*
* Además deja en lcA\dbc_propiedades.txt los triggers del DBC de Sisclin
* según DBGETPROP, para confirmar los identificadores que lee Madriguera.
*
* Uso, desde VFP 9:  DO 5a_diferencial.prg
* Ajustar las tres rutas. lcA y lcB deben existir y estar vacías.

LOCAL lcA, lcB, lcDbc
lcA = "\\10.253.2.30\Sistemas\SoporteTi\dif\A"
lcB = "\\10.253.2.30\Sistemas\SoporteTi\dif\B"
lcDbc = "\\10.253.2.30\Sistemas\SoporteTi\sisclin\DATA\data.dbc"

SET SAFETY OFF
SET EXCLUSIVE ON
SET NULL OFF
SET DELETED OFF
SET CENTURY ON
SET DATE ANSI
CLOSE ALL

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcA) + "DIF") FREE ;
    (c C(10), n N(10,2), f F(8,3), i I, b B(2), y Y, ;
     d D, t T, l L, cn C(5) NULL, dn D NULL)
INDEX ON c TAG c
FOR lnI = 1 TO 3
    APPEND BLANK
    REPLACE c WITH "REG" + TRANSFORM(lnI), n WITH 10, f WITH 1.5, ;
        i WITH 1, b WITH 1, y WITH 1, d WITH {^2026-01-01}, ;
        t WITH {^2026-01-01 00:00:00}, l WITH .F., cn WITH "x", ;
        dn WITH {^2026-01-01}
ENDFOR
USE
COPY FILE (ADDBS(lcA) + "DIF.DBF") TO (ADDBS(lcB) + "DIF.DBF")
COPY FILE (ADDBS(lcA) + "DIF.CDX") TO (ADDBS(lcB) + "DIF.CDX")

* ------------------------------------------------- cambios hechos por VFP
USE (ADDBS(lcA) + "DIF") EXCLUSIVE
GO 1
REPLACE n WITH -3.5, f WITH 2.125, i WITH -7, b WITH 2.75, ;
    y WITH 99.0001, d WITH {^2026-12-10}, ;
    t WITH {^2026-12-10 08:30:15}, l WITH .T., cn WITH .NULL.
GO 2
DELETE
GO 3
BLANK FIELDS n, f, d, t, l
REPLACE dn WITH .NULL.
USE

* ------------------------------------------ comprobaciones de la copia B
* Ejecutar después de 5a_diferencial.sh: descomentar y volver a correr
* solo este bloque.
* USE (ADDBS(lcB) + "DIF") EXCLUSIVE
* SET ORDER TO c
* ? SEEK("REG1"), SEEK("REG2"), SEEK("REG3")   && .T. .T. .T.
* BROWSE
* USE

* ------------------------------------- propiedades del DBC de Sisclin
OPEN DATABASE (lcDbc) SHARED
SET TEXTMERGE TO (ADDBS(lcA) + "dbc_propiedades.txt") NOSHOW
SET TEXTMERGE ON
LOCAL laTablas[1], lnN, lcT
lnN = ADBOBJECTS(laTablas, "TABLE")
FOR lnI = 1 TO lnN
    lcT = laTablas[lnI]
    \<<lcT>>|<<DBGETPROP(lcT, "TABLE", "UpdateTrigger")>>|<<DBGETPROP(lcT, "TABLE", "DeleteTrigger")>>|<<DBGETPROP(lcT, "TABLE", "InsertTrigger")>>|<<DBGETPROP(lcT, "TABLE", "RuleExpression")>>
ENDFOR
SET TEXTMERGE OFF
SET TEXTMERGE TO
CLOSE DATABASES
? "Listo. Ahora ejecutar docs/vfp/5a_diferencial.sh en Linux."
