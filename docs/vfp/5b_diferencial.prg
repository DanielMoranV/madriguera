* Prueba diferencial de la fase 5b (memos): VFP real frente a Madriguera.
*
* 1. Crea en lcA una tabla libre DIFM con memos de texto, binario (NOCPTRANS)
*    y con NULL, ocho registros, y la copia byte a byte a lcB.
* 2. VFP hace en lcA los cambios de abajo. Madriguera hará los mismos en lcB
*    con docs/vfp/5b_diferencial.sh.
* 3. Al comparar, DIFM.DBF y DIFM.FPT de lcA y de lcB deben ser idénticos
*    byte a byte (el mismo día: la cabecera guarda la fecha).
*
* Casos: memo más corto en el sitio (1 y 2), memo que no cabe y va al final
* (3), memo nuevo donde no había (4), memo vaciado (5), NULL (6), binario (7)
* y texto con acentos y saltos de línea CRLF (8).
*
* Uso, desde VFP 9:  DO 5b_diferencial.prg
* Ajustar las dos rutas. lcA y lcB deben existir y estar vacías.

LOCAL lcA, lcB, lnI
lcA = "\\10.253.2.30\Sistemas\SoporteTi\dif5b\A"
lcB = "\\10.253.2.30\Sistemas\SoporteTi\dif5b\B"

SET SAFETY OFF
SET EXCLUSIVE ON
SET NULL OFF
SET DELETED OFF
SET BLOCKSIZE TO 64
CLOSE ALL

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcA) + "DIFM") FREE ;
    (c C(2), m M, mb M NOCPTRANS, mn M NULL)
FOR lnI = 1 TO 8
    APPEND BLANK
    REPLACE c WITH TRANSFORM(lnI, "@L 99"), mb WITH "bin", mn WITH "x"
ENDFOR
GO 1
REPLACE m WITH "corto"
GO 2
REPLACE m WITH REPLICATE("x", 100)
GO 3
REPLACE m WITH "abc"
GO 5
REPLACE m WITH "borrar"
GO 8
REPLACE m WITH "texto"
USE
COPY FILE (ADDBS(lcA) + "DIFM.DBF") TO (ADDBS(lcB) + "DIFM.DBF")
COPY FILE (ADDBS(lcA) + "DIFM.FPT") TO (ADDBS(lcB) + "DIFM.FPT")

* ------------------------------------------------- cambios hechos por VFP
USE (ADDBS(lcA) + "DIFM") EXCLUSIVE
GO 1
REPLACE m WITH "otro"
GO 2
REPLACE m WITH REPLICATE("y", 57)
GO 3
REPLACE m WITH REPLICATE("z", 200)
GO 4
REPLACE m WITH "nuevo"
GO 5
REPLACE m WITH ""
GO 6
REPLACE mn WITH .NULL.
GO 7
REPLACE mb WITH CHR(0) + CHR(1) + CHR(255)
GO 8
* "ñandú" CRLF "árbol" en cp1252, con CHR() para no depender de la
* codificación de este archivo.
REPLACE m WITH CHR(241) + "and" + CHR(250) + CHR(13) + CHR(10) + CHR(225) + "rbol"
USE

* ------------------------------------------ comprobación de la copia B
* Ejecutar después de 5b_diferencial.sh: descomentar y volver a correr
* solo este bloque.
* USE (ADDBS(lcB) + "DIFM") EXCLUSIVE
* BROWSE
* USE

? "Listo. Ahora ejecutar docs/vfp/5b_diferencial.sh en Linux."
