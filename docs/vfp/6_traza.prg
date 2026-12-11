* Experimento de la fase 6: qué lee, escribe y bloquea VFP 9 en el CDX, y en
* qué orden. Se ejecuta con Process Monitor (Sysinternals) capturando, para
* ver cada ReadFile/WriteFile/LockFile/UnlockFile de vfp9.exe con su offset.
*
* Sirve para saber:
*   - si VFP bloquea el índice para leerlo (SEEK, GO BOTTOM, SKIP por un tag)
*     o lee sin bloquear y se fía del contador de cambios (bytes 8-11);
*   - en qué orden escribe al cambiar una clave: contador, páginas nuevas,
*     páginas existentes, cabecera del tag;
*   - qué relee tras ver el contador cambiado.
*
* Cada fase va entre marcas: VFP crea lcBase\marca_N_<nombre>.txt antes de
* empezarla, y la creación aparece en la traza (CreateFile), así se sabe a qué
* fase pertenece cada operación.
*
* Uso (en Windows):
*   1. Process Monitor: Filter > Process Name is vfp9.exe (Include) y
*      Path contains dif6f (Include). Vaciar la captura (Ctrl+X).
*   2. DO 6_traza.prg desde VFP 9 (borrar antes un 6_traza.fxp viejo).
*      Ajustar lcBase; la carpeta debe existir y estar vacía.
*   3. Al terminar, File > Save > All events, formato CSV, a lcBase\traza.csv.
*      Opcional: Options > Enable Advanced Output para ver los offsets de
*      LockFile.

LOCAL lnI, lnN
PRIVATE pcBase
pcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif6f"

SET SAFETY OFF
SET EXCLUSIVE OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 1
SET COLLATE TO "MACHINE"
CLOSE ALL

* Preparación (fuera de las marcas): 400 registros, para que cada tag tenga
* varias hojas y un nodo interior.
CREATE TABLE (ADDBS(pcBase) + "TRZ") FREE (id I, cod C(10), cnt N(8), m M)
FOR lnI = 1 TO 400
    INSERT INTO TRZ VALUES (lnI, "C" + TRANSFORM(lnI * 7 % 401, "@L 999999"), 0, "")
ENDFOR
INDEX ON id TAG id
INDEX ON cod TAG cod
USE
USE (ADDBS(pcBase) + "TRZ") SHARED
lnN = 0

= Marca(@lnN, "seek")
SET ORDER TO TAG cod
= SEEK("C000200")

= Marca(@lnN, "go_bottom")
GO BOTTOM

= Marca(@lnN, "skip_20")
GO TOP
SKIP 20

= Marca(@lnN, "seek_otra_vez")
= SEEK("C000300")

= Marca(@lnN, "replace_sin_indice")
SET ORDER TO
GO 50
REPLACE cnt WITH cnt + 1
UNLOCK

= Marca(@lnN, "replace_indexado")
GO 60
REPLACE cod WITH "ZZ0000060"
UNLOCK

= Marca(@lnN, "replace_indexado_parte_hoja")
* Muchas claves nuevas que caen en la misma hoja, hasta partirla.
FOR lnI = 1 TO 40
    GO lnI + 100
    REPLACE cod WITH "M" + TRANSFORM(lnI, "@L 99999999")
    UNLOCK
ENDFOR

= Marca(@lnN, "insert")
INSERT INTO TRZ VALUES (401, "N000401", 0, "")
UNLOCK

= Marca(@lnN, "replace_memo")
GO 70
REPLACE m WITH REPLICATE("x", 300)
UNLOCK

= Marca(@lnN, "delete")
GO 80
DELETE
UNLOCK

= Marca(@lnN, "seek_tras_escribir")
SET ORDER TO TAG cod
= SEEK("M00000020")

= Marca(@lnN, "fin")
CLOSE ALL
? "Listo. Guardar la traza de Process Monitor."

PROCEDURE Marca(tnN, tcNombre)
    tnN = tnN + 1
    = STRTOFILE(tcNombre, ADDBS(pcBase) + "marca_" + TRANSFORM(tnN) + "_" + tcNombre + ".txt")
ENDPROC
