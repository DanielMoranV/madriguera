* Experimento de la fase 6: ¿ve VFP 9 los bloqueos que toma Madriguera?
*
* Crea una tabla libre RES de 10 registros con un tag, la abre compartida,
* crea lcBase\listo.txt y espera lcBase\bloqueado.txt. Para entonces
* docs/vfp/6_respeto.py tiene tomados, desde Linux:
*
*   registro 5          bloqueo OFD (el que usa Madriguera)
*   registro 6          bloqueo POSIX (fcntl clásico)
*   cabecera            bloqueo OFD
*   índice (RES.CDX)    bloqueo OFD
*
* VFP intenta bloquear los registros 5, 6 y 7 (libre, de control), la
* cabecera, la tabla entera y cambiar un campo indexado del registro 8, y
* escribe lo que consiguió en lcBase\respeto.txt. Lo esperado: solo el
* registro 7 se puede bloquear, y el REPLACE falla porque el índice está
* bloqueado.
*
* Uso: arrancar antes docs/vfp/6_respeto.py en Linux. Desde VFP 9:
* DO 6_respeto.prg (borrar antes un 6_respeto.fxp viejo). Ajustar lcBase. La
* carpeta debe existir y estar vacía.

LOCAL lcBase, lnI, lcRes, lnInicio
PRIVATE pnError
lcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6e"

SET SAFETY OFF
SET EXCLUSIVE OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 1
CLOSE ALL

CREATE TABLE (ADDBS(lcBase) + "RES") FREE (c C(10))
FOR lnI = 1 TO 10
    INSERT INTO RES VALUES ("R" + TRANSFORM(lnI))
ENDFOR
INDEX ON c TAG c
USE
USE (ADDBS(lcBase) + "RES") SHARED
= STRTOFILE("listo", ADDBS(lcBase) + "listo.txt")

lnInicio = SECONDS()
DO WHILE !FILE(ADDBS(lcBase) + "bloqueado.txt")
    = INKEY(0.3, "H")
    IF SECONDS() - lnInicio > 300
        ? "Linux no bloqueó"
        CANCEL
    ENDIF
ENDDO

lcRes = ""
lcRes = lcRes + "rlock 5 (OFD): " + Si(RLOCK("5", "RES")) + CHR(13) + CHR(10)
UNLOCK
lcRes = lcRes + "rlock 6 (POSIX): " + Si(RLOCK("6", "RES")) + CHR(13) + CHR(10)
UNLOCK
lcRes = lcRes + "rlock 7 (libre): " + Si(RLOCK("7", "RES")) + CHR(13) + CHR(10)
UNLOCK
lcRes = lcRes + "cabecera (OFD): " + Si(RLOCK("0", "RES")) + CHR(13) + CHR(10)
UNLOCK
lcRes = lcRes + "flock: " + Si(FLOCK("RES")) + CHR(13) + CHR(10)
UNLOCK

pnError = 0
ON ERROR pnError = ERROR()
GO 8
REPLACE c WITH "CAMBIADO"
ON ERROR
UNLOCK
lcRes = lcRes + "replace indexado del 8 (índice OFD): " + ;
    IIF(pnError = 0, "se hizo", "error " + TRANSFORM(pnError)) + CHR(13) + CHR(10)

= STRTOFILE(lcRes, ADDBS(lcBase) + "respeto.txt")
CLOSE ALL
? lcRes

FUNCTION Si(tlOk)
    RETURN IIF(tlOk, "lo consiguió", "bloqueado por otro")
ENDFUNC
