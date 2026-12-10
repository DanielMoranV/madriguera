* Experimento de la fase 5c: cómo parte VFP 9 los nodos interiores (y la raíz)
* de un CDX al insertar claves, con tres tamaños de clave a la vez.
*
* Crea una tabla libre INT vacía con tres tags y le hace 300 INSERT. Tras cada
* uno guarda una copia del CDX. Las claves casi no se comprimen, así que caben
* pocas por hoja y los nodos interiores se llenan pronto:
*
*   A  C(60)   claves crecientes: siempre al final (capacidad interior 7)
*   B  C(100)  claves decrecientes: siempre al principio (capacidad 4)
*   C  C(160)  claves pseudoaleatorias: en cualquier sitio (capacidad 2)
*
* También dice en qué orden actualiza VFP los tags en una misma operación
* (alfabético o de creación): las páginas nuevas de los tres salen del mismo
* final de archivo.
*
*   lcBase\base\INT.DBF, INT.CDX   estado inicial (tags vacíos)
*   lcBase\snap\001.CDX ... 300.CDX
*   lcBase\ops.txt                 una línea por paso: recno|a|b|c
*
* Uso, desde VFP 9:  DO 5c_interiores.prg
* Ajustar lcBase. La carpeta debe existir y estar vacía.

LOCAL lcBase, lnI, lnSemilla, lcA, lcB, lcC
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif5ci"

SET SAFETY OFF
SET EXCLUSIVE ON
SET DELETED OFF
SET TALK OFF
SET COLLATE TO "MACHINE"
CLOSE ALL
MKDIR (ADDBS(lcBase) + "base")
MKDIR (ADDBS(lcBase) + "snap")

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcBase) + "INT") FREE (a C(60), b C(100), c C(160))
* Creados en orden C, A, B: distinto del alfabético, para ver cuál usa VFP.
INDEX ON c TAG c
INDEX ON a TAG a
INDEX ON b TAG b
USE
COPY FILE (ADDBS(lcBase) + "INT.DBF") TO (ADDBS(lcBase) + "base\INT.DBF")
COPY FILE (ADDBS(lcBase) + "INT.CDX") TO (ADDBS(lcBase) + "base\INT.CDX")

* ------------------------------------------------------------- 300 INSERT
lnSemilla = 777
FOR lnI = 1 TO 300
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    lcA = "A" + TRANSFORM(lnI, "@L 99999") + REPLICATE("x", 54)
    lcB = "B" + TRANSFORM(100000 - lnI, "@L 99999") + REPLICATE("y", 94)
    lcC = CHR(65 + MOD(lnSemilla, 26)) + CHR(65 + MOD(INT(lnSemilla / 26), 26)) + ;
        TRANSFORM(MOD(lnSemilla, 99999), "@L 99999") + REPLICATE("z", 153)
    USE (ADDBS(lcBase) + "INT") EXCLUSIVE
    INSERT INTO INT VALUES (lcA, lcB, lcC)
    USE
    COPY FILE (ADDBS(lcBase) + "INT.CDX") TO ;
        (ADDBS(lcBase) + "snap\" + TRANSFORM(lnI, "@L 999") + ".CDX")
    = STRTOFILE(TRANSFORM(lnI) + "|" + RTRIM(lcA) + "|" + RTRIM(lcB) + "|" + ;
        RTRIM(lcC) + CHR(13) + CHR(10), ADDBS(lcBase) + "ops.txt", 1)
ENDFOR

? "Listo. 300 pasos en " + ADDBS(lcBase) + "snap"
