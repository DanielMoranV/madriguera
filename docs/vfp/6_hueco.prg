* Experimento de la fase 6: ¿pisa Linux con ceros lo que VFP acaba de añadir
* al final de un archivo? (docs/LECCIONES.md, 20m)
*
* VFP crea la tabla libre lcBase\HUE (c C(30), 30 registros), la abre
* compartida y crea listo.txt. Después, en cada ronda N que pide
* docs/vfp/6_hueco.py (pide_N.txt), da de alta un registro con 30 veces una
* letra distinta y crea hecho_N.txt. Linux escribe entonces justo detrás del
* final del DBF, de una forma distinta en cada ronda, y comprueba leyendo del
* servidor si las 30 letras de VFP siguen ahí. (FOPEN no sirve: abre el
* archivo sin compartir.)
*
* Uso: arrancar antes docs/vfp/6_hueco.py en Linux. Desde VFP 9:
* DO 6_hueco.prg (borrar antes un 6_hueco.fxp viejo). Ajustar lcBase. La
* carpeta debe existir y estar vacía.

LOCAL lcBase, lnI, lnN, lnInicio
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6n"

SET SAFETY OFF
SET EXCLUSIVE OFF
SET TALK OFF
CLOSE ALL
CREATE TABLE (ADDBS(lcBase) + "HUE") FREE (c C(30))
FOR lnI = 1 TO 30
    INSERT INTO HUE VALUES (REPLICATE("0", 30))
ENDFOR
USE
USE (ADDBS(lcBase) + "HUE") SHARED
= STRTOFILE("listo", ADDBS(lcBase) + "listo.txt")

lnN = 1
lnInicio = SECONDS()
DO WHILE SECONDS() - lnInicio < 300
    IF FILE(ADDBS(lcBase) + "fin_linux.txt")
        EXIT
    ENDIF
    IF FILE(ADDBS(lcBase) + "pide_" + TRANSFORM(lnN) + ".txt")
        INSERT INTO HUE VALUES (REPLICATE(CHR(64 + lnN), 30))
        UNLOCK
        FLUSH FORCE
        = STRTOFILE("ok", ADDBS(lcBase) + "hecho_" + TRANSFORM(lnN) + ".txt")
        lnN = lnN + 1
        lnInicio = SECONDS()
    ELSE
        = INKEY(0.1, "H")
    ENDIF
ENDDO
CLOSE ALL
? "Listo: " + TRANSFORM(lnN - 1) + " rondas."
