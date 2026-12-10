* Experimento de la fase 5c: cómo mantiene VFP 9 un CDX al cambiar campos
* indexados (REPLACE), paso a paso.
*
* Crea una tabla libre EXP con dos tags:
*   K  sobre un C(100) con claves casi sin prefijo común: caben unas cinco por
*      hoja y cuatro por nodo interior, así que hay divisiones a menudo y el
*      árbol tiene varios niveles con solo 60 registros;
*   S  sobre un C(10), con muchas claves por hoja.
* El CDX inicial lo construye INDEX ON. Después hace 200 REPLACE deterministas
* sobre K o sobre S y guarda una copia del CDX tras cada uno:
*
*   lcBase\base\EXP.DBF, EXP.CDX   estado inicial
*   lcBase\snap\001.CDX ... 200.CDX
*   lcBase\ops.txt                 una línea por paso: paso|recno|campo|valor
*
* Con eso Madriguera deduce la regla de división de páginas y repite los
* mismos pasos para compararlos byte a byte.
*
* Uso, desde VFP 9:  DO 5c_experimento.prg
* Ajustar lcBase. La carpeta debe existir y estar vacía.

LOCAL lcBase, lnI, lnSemilla, lnRec, lnOtro, lcValor, lcCampo, lcPaso
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif5c"

SET SAFETY OFF
SET EXCLUSIVE ON
SET DELETED OFF
SET TALK OFF
CLOSE ALL
MKDIR (ADDBS(lcBase) + "base")
MKDIR (ADDBS(lcBase) + "snap")

* ---------------------------------------------------------------- tabla base
CREATE TABLE (ADDBS(lcBase) + "EXP") FREE (id N(6), k C(100), s C(10))
FOR lnI = 1 TO 60
    INSERT INTO EXP VALUES (lnI, Clave(lnI * 7919), ;
        PADL(TRANSFORM(lnI * 1000), 10, "0"))
ENDFOR
INDEX ON k TAG k
INDEX ON s TAG s
USE
COPY FILE (ADDBS(lcBase) + "EXP.DBF") TO (ADDBS(lcBase) + "base\EXP.DBF")
COPY FILE (ADDBS(lcBase) + "EXP.CDX") TO (ADDBS(lcBase) + "base\EXP.CDX")

* ------------------------------------------------------------ 200 REPLACE
lnSemilla = 12345
FOR lnI = 1 TO 200
    lnSemilla = MOD(lnSemilla * 16807, 2147483647)
    lnRec = 1 + MOD(lnSemilla, 60)
    USE (ADDBS(lcBase) + "EXP") EXCLUSIVE
    DO CASE
    CASE MOD(lnI, 10) = 0
        * Clave repetida: la de otro registro.
        lnOtro = 1 + MOD(INT(lnSemilla / 60), 60)
        GO lnOtro
        lcValor = k
        lcCampo = "K"
    CASE MOD(lnI, 2) = 1
        lcValor = Clave(lnSemilla)
        lcCampo = "K"
    OTHERWISE
        lcValor = PADL(TRANSFORM(MOD(lnSemilla, 100000) * 10), 10, "0")
        lcCampo = "S"
    ENDCASE
    GO lnRec
    IF lcCampo = "K"
        REPLACE k WITH lcValor
    ELSE
        REPLACE s WITH lcValor
    ENDIF
    USE
    lcPaso = TRANSFORM(lnI, "@L 999")
    COPY FILE (ADDBS(lcBase) + "EXP.CDX") TO (ADDBS(lcBase) + "snap\" + lcPaso + ".CDX")
    = STRTOFILE(lcPaso + "|" + TRANSFORM(lnRec) + "|" + lcCampo + "|" + ;
        RTRIM(lcValor) + CHR(13) + CHR(10), ADDBS(lcBase) + "ops.txt", 1)
ENDFOR
COPY FILE (ADDBS(lcBase) + "EXP.DBF") TO (ADDBS(lcBase) + "snap\FINAL.DBF")

? "Listo. 200 pasos en " + ADDBS(lcBase) + "snap"

* Clave de 100 caracteres casi sin prefijo común con sus vecinas.
FUNCTION Clave(tnN)
    RETURN CHR(65 + MOD(tnN, 26)) + CHR(65 + MOD(INT(tnN / 26), 26)) + ;
        TRANSFORM(MOD(tnN, 99999), "@L 99999") + REPLICATE("x", 93)
ENDFUNC
