* Experimento de la fase 12: qué hace VFP 9 con los tags descendentes, FOR,
* UNIQUE y con clave NULL al cambiar, añadir, borrar y recuperar registros.
*
* Prepara en lcBase\base una tabla libre T:
*   cod C(6), num N(6), act L, nom C(10) NULL, obs C(10)
* con 600 registros (cod C000..C149, cuatro veces cada uno; act .T. uno de
* cada tres; nom NULL uno de cada diez) y los de recno múltiplo de 25 ya
* borrados, y los tags:
*   COD   cod                      normal, de control
*   DCOD  cod DESCENDING
*   DNUM  num DESCENDING
*   FACT  cod FOR act
*   FVIV  cod FOR !DELETED()
*   UCOD  cod UNIQUE
*   NOM   nom                      (clave con NULL)
* Copia la base a m (sin tocar: la usa Madriguera) y a una carpeta por
* operación, que VFP hace con la tabla abierta compartida:
*   u1  REPLACE cod WITH "Z001" en el 1 (el que tiene C001 en UCOD)
*   u2  REPLACE cod WITH "Z002" en el 151 (C001 también, pero no está en UCOD)
*   u3  REPLACE cod WITH "C003" en el 2 (de C002, que tiene en UCOD, a una
*       clave que ya está en UCOD por el 4)
*   f1  REPLACE act WITH .F. en el 3 y REPLACE act WITH .T. en el 4
*   a1  INSERT con cod C005 (ya está en UCOD), act .T. y nom "NUEVO"
*   a2  INSERT con cod Y999 (nueva), act .F. y nom NULL
*   d1  DELETE del 5 (sale de FVIV)
*   d2  RECALL del 25 (borrado en la base: entra en FVIV)
*   n1  REPLACE nom WITH .NULL. en el 6 y REPLACE nom WITH "OTRO" en el 10
*   s1  300 INSERT seguidos con claves repartidas (divisiones de páginas)
*
* Uso (en Windows):
*   1. Process Monitor: Filter > Process Name is vfp9.exe (Include) y
*      Path contains dif12 (Include). Options > Enable Advanced Output.
*      Vaciar la captura (Ctrl+X).
*   2. Borrar 12_indices.fxp si existe y DO 12_indices.prg desde VFP 9.
*   3. Al terminar: File > Save > All events, CSV, a lcBase\traza.csv.
*   4. Avisar: resultado.txt queda en lcBase.

LOCAL lnI, lnN
PRIVATE pcBase
pcBase = "\\10.253.2.30\Sistemas\SoporteTi\dif12"

SET SAFETY OFF
SET TALK OFF
SET MULTILOCKS ON
SET REPROCESS TO 1
SET COLLATE TO "MACHINE"
SET DELETED OFF
SET NULL OFF
SET EXACT OFF
CLOSE ALL
ERASE (ADDBS(pcBase) + "resultado.txt")
ON ERROR = STRTOFILE("ERROR " + TRANSFORM(ERROR()) + " " + MESSAGE() + " en " + ;
    PROGRAM() + " linea " + TRANSFORM(LINENO()) + CHR(13) + CHR(10), ;
    ADDBS(pcBase) + "resultado.txt", .T.)

* ---------------------------------------------------------------- base
SET EXCLUSIVE ON
MKDIR (ADDBS(pcBase) + "base")
CREATE TABLE (ADDBS(pcBase) + "base\t") FREE ;
    (cod C(6), num N(6), act L, nom C(10) NULL, obs C(10))
FOR lnI = 1 TO 600
    INSERT INTO t VALUES ("C" + PADL(TRANSFORM(MOD(lnI - 1, 150)), 3, "0"), ;
        MOD(lnI * 37, 1000), MOD(lnI, 3) = 0, ;
        IIF(MOD(lnI, 10) = 0, .NULL., "N" + PADL(TRANSFORM(MOD(lnI * 7, 50)), 3, "0")), ;
        "O" + TRANSFORM(lnI))
ENDFOR
DELETE FOR MOD(RECNO(), 25) = 0
INDEX ON cod TAG cod
INDEX ON cod TAG dcod DESCENDING
INDEX ON num TAG dnum DESCENDING
INDEX ON cod TAG fact FOR act
INDEX ON cod TAG fviv FOR !DELETED()
INDEX ON cod TAG ucod UNIQUE
INDEX ON nom TAG nom
USE

= Copiar("m")
= Copiar("u1")
= Copiar("u2")
= Copiar("u3")
= Copiar("f1")
= Copiar("a1")
= Copiar("a2")
= Copiar("d1")
= Copiar("d2")
= Copiar("n1")
= Copiar("s1")
= Resultado("base")

SET EXCLUSIVE OFF
lnN = 0

= Abrir("u1")
= Marca(@lnN, "u1")
GO 1
REPLACE cod WITH "Z001"
UNLOCK
= Cerrar("u1")

= Abrir("u2")
GO 151
REPLACE cod WITH "Z002"
UNLOCK
= Cerrar("u2")

= Abrir("u3")
GO 2
REPLACE cod WITH "C003"
UNLOCK
= Cerrar("u3")

= Abrir("f1")
= Marca(@lnN, "f1")
GO 3
REPLACE act WITH .F.
UNLOCK
GO 4
REPLACE act WITH .T.
UNLOCK
= Cerrar("f1")

= Abrir("a1")
= Marca(@lnN, "a1")
INSERT INTO t VALUES ("C005", 5, .T., "NUEVO", "A1")
UNLOCK
= Cerrar("a1")

= Abrir("a2")
INSERT INTO t VALUES ("Y999", 999, .F., .NULL., "A2")
UNLOCK
= Cerrar("a2")

= Abrir("d1")
= Marca(@lnN, "d1")
GO 5
DELETE
UNLOCK
= Cerrar("d1")

= Abrir("d2")
= Marca(@lnN, "d2")
GO 25
RECALL
UNLOCK
= Cerrar("d2")

= Abrir("n1")
= Marca(@lnN, "n1")
GO 6
REPLACE nom WITH .NULL.
UNLOCK
GO 10
REPLACE nom WITH "OTRO"
UNLOCK
= Cerrar("n1")

= Abrir("s1")
= Marca(@lnN, "s1")
FOR lnI = 1 TO 300
    INSERT INTO t VALUES ("S" + PADL(TRANSFORM(MOD(lnI * 53, 400)), 3, "0"), ;
        MOD(lnI * 91, 2000), MOD(lnI, 2) = 0, ;
        IIF(MOD(lnI, 7) = 0, .NULL., "S" + PADL(TRANSFORM(lnI), 3, "0")), ;
        "S" + TRANSFORM(lnI))
    UNLOCK
ENDFOR
= Cerrar("s1")
= Marca(@lnN, "fin")

= STRTOFILE("FIN" + CHR(13) + CHR(10), ADDBS(pcBase) + "resultado.txt", .T.)
ON ERROR
MESSAGEBOX("12_indices terminado")

* ------------------------------------------------------------------------

PROCEDURE Copiar(tcDestino)
    LOCAL lcOrigen, lcDestino, laArch[1], lnK
    lcOrigen = ADDBS(pcBase) + "base\"
    lcDestino = ADDBS(pcBase) + tcDestino + "\"
    MKDIR (lcDestino)
    FOR lnK = 1 TO ADIR(laArch, lcOrigen + "*.*")
        COPY FILE (lcOrigen + laArch[lnK, 1]) TO (lcDestino + laArch[lnK, 1])
    ENDFOR
ENDPROC

PROCEDURE Abrir(tcCopia)
    USE (ADDBS(pcBase) + tcCopia + "\t") SHARED
ENDPROC

PROCEDURE Cerrar(tcCopia)
    USE
    = Resultado(tcCopia)
ENDPROC

PROCEDURE Marca(tnN, tcNombre)
    tnN = tnN + 1
    = STRTOFILE(tcNombre, ADDBS(pcBase) + "marca_" + TRANSFORM(tnN) + "_" + tcNombre + ".txt")
ENDPROC

* Por cada tag, los recnos en el orden del tag (SET ORDER, con los borrados).
PROCEDURE Resultado(tcCopia)
    LOCAL lcSalida, lnSel, lnK, lcLinea
    lnSel = SELECT()
    lcSalida = ADDBS(pcBase) + "resultado.txt"
    = STRTOFILE("== " + tcCopia + CHR(13) + CHR(10), lcSalida, .T.)
    SELECT 0
    USE (ADDBS(pcBase) + tcCopia + "\t") SHARED AGAIN ALIAS ver
    = STRTOFILE("registros " + TRANSFORM(RECCOUNT()) + CHR(13) + CHR(10), lcSalida, .T.)
    FOR lnK = 1 TO TAGCOUNT()
        SET ORDER TO (TAG(lnK))
        lcLinea = TAG(lnK) + ":"
        SCAN
            lcLinea = lcLinea + " " + TRANSFORM(RECNO())
        ENDSCAN
        = STRTOFILE(lcLinea + CHR(13) + CHR(10), lcSalida, .T.)
    ENDFOR
    USE IN ver
    SELECT (lnSel)
ENDPROC
