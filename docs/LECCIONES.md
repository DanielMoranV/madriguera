# Lecciones heredadas

Madriguera nace de un proyecto que lleva años leyendo en producción las tablas
FoxPro de dos sistemas independientes, una clínica y un laboratorio, sobre una
carpeta compartida (CIFS) mientras el sistema FoxPro sigue en uso. Este
documento reúne lo que ese proyecto aprendió, para que el motor no tenga que
volver a descubrirlo.

Cada lección indica **dónde se aplica en Madriguera** o si queda pendiente.
Las referencias entre paréntesis apuntan a archivos del proyecto original
(`data-analytics-sisclin`), donde se puede ver el detalle.

## Formato y datos reales

### 1. La cabecera no dice cuántos registros hay

El número de registros de la cabecera puede estar desactualizado, y hay tablas
con registros válidos **después** de un `0x1A` intermedio. Una librería que
confía en la cabecera, como `dbfread`, se detuvo en 88.583 de 218.318 registros
de una tabla de atenciones (`app/core/etl/foxpro_reader.py`,
`app/core/etl/extractor.py`).

- **Aplicado:** el conteo por omisión es físico,
  `(tamaño − cabecera) / longitud_registro` (`ConteoRegistros::Fisico`). Un
  registro cuyo byte de borrado es `0x1A` se trata como activo y conserva la
  bandera en `Registro::bandera`. `Diagnostico` informa de la diferencia.

### 2. Los datos corruptos no deben detener la lectura

Hay fechas imposibles, números desbordados (asteriscos) y punteros de memo rotos
en tablas de producción.

- **Aplicado:** esos campos se devuelven como `Valor::Invalido` con los bytes
  originales; el resto del registro se lee normalmente.
- Una fecha válida para el formato pero absurda para el negocio (se vio
  `2220-01-08`) **no** es un error del motor: la decide quien consume los datos.

### 3. Los registros borrados son información

El sistema clínico pierde la clave de un servicio al borrarlo, y la única forma
de detectar esas bajas es leer también los registros borrados
(`docs/SERVICE_TOMBSTONES_SC0012.md`).

- **Aplicado:** los recorridos incluyen los borrados por omisión;
  `sin_borrados()` los omite.

### 4. Tipos de campo que aparecen de verdad

Un escaneo de 248 tablas encontró solo `C`, `N`, `T`, `L`, `I`, `D`, `M` y el
campo de sistema `_NullFlags` (`dbf_writer/PLAN.md`, sección 2).

- **Aplicado:** el motor soporta además `F`, `B`, `Y`, `G`, `W`, `V` y `Q`,
  pero las pruebas priorizan los ocho tipos reales.

### 5. NULL vive en `_NullFlags`, no en el campo

45 campos `C` y 14 `N` tenían el flag *nullable*. FoxPro guarda el NULL en un
bitmap oculto; escribir el campo sin tocar el bitmap es corrupción silenciosa
(`dbf_writer/PLAN.md`).

- **Aplicado en lectura:** `Valor::Nulo` (NULL) es distinto de `Valor::Vacio`
  (en blanco), igual que `ISNULL()` y `EMPTY()` en FoxPro. `_NullFlags` no se
  muestra como campo.
- **Pendiente de verificar contra VFP real:** el orden de bits en un campo
  `V`/`Q` que además admite NULL. Ninguna tabla real los usa.

### 6. Autoincrementales

95 de 248 tablas tienen autoincremental. El contador vive en el descriptor del
campo (bytes 19–23), no en los registros, y FoxPro respeta un valor reservado
desde fuera (`dbf_writer/writer.py`).

- **Aplicado:** `Campo::autoinc_siguiente` y `Campo::autoinc_paso`.
- **Aplicado al escribir (fase 5c):** un alta toma el siguiente valor y
  avanza el de la cabecera bajo el bloqueo de la cabecera; cambiarlo se
  rechaza, como VFP con `SET AUTOINCERROR ON`.

### 7. Fechas y horas

`D` es texto `AAAAMMDD`; `T` son 4 bytes de día juliano y 4 de milisegundos.

- **Aplicado.** Un `T` con milisegundos fuera del día se marca inválido.

### 8. Codepage

El proyecto original usaba Windows-1252 fijo. Las tablas traen la codepage en
el byte 29 de la cabecera, pero muchas antiguas lo tienen en 0.

- **Aplicado:** se usa la marca de la cabecera; si es 0, la codepage por omisión
  de la fuente (`codepage = "cp1252"` en la configuración).

## Índices CDX

### 9. Un lector estricto, con plan B

El lector CDX del proyecto original falla ante cualquier anomalía y el
extractor cae entonces al recorrido completo. Además comprueba que el registro
encontrado contiene la clave buscada (`app/core/etl/cdx_reader.py`,
`extract_table_by_cdx_ids` en `app/core/etl/extractor.py`).

- **Aplicado:** `cdx::ArchivoCdx` valida cada página (atributos, conteos,
  anchos de bits, offsets, profundidad, ciclos entre hermanas) y devuelve
  `Error::IndiceInvalido` ante cualquier anomalía. `indice::Indice::buscar`
  recalcula la clave de cada registro encontrado con el evaluador de
  expresiones y, si no coincide, devuelve `Error::IndiceInconsistente`. En modo
  `Auto`, `Tabla::buscar` cae al recorrido completo e informa del motivo en
  `Via::Recorrido`. Si el CDX cambia durante una búsqueda, `Error::ArchivoCambio`
  (no se cae al recorrido: se debe reintentar).
- **Verificado contra datos reales** (diciembre de 2026): las claves de
  carácter, numéricas, de fecha, de fecha y hora y de campos `I` de las 141
  tablas con CDX de las copias de Sisclin y Sislab; 134 cuadran entera y en
  7 solo difieren registros sueltos, como un índice desactualizado (la
  octava, `sc00l01`, era el año 0000: lección 31). Los
  filtros `FOR`, `UNIQUE` y los tags descendentes, contra VFP 9 (lección
  30). **Pendiente:** la colación `GENERAL` (hoy la verificación detecta la
  diferencia). Se comprueba con `madriguera validar-indice`.

### 10. Modo sombra

`SISLAB_CDX_READ_MODE = shadow` ejecuta la búsqueda por índice y el recorrido
completo y compara resultados (`app/config.py`).

- **Aplicado:** `ModoBusqueda::Verificar` (`buscar --modo verificar`) compara
  los registros del índice con los del recorrido y falla si difieren; además
  `Indice::validar` (`madriguera validar-indice`) compara cada entrada de un tag
  con los datos y lista claves distintas, desorden, entradas fuera de la tabla,
  repetidas y registros sin entrada.

### 11. Qué campos se pueden escribir en una tabla con CDX

No hay que rechazar toda tabla con CDX, sino cualquier campo que aparezca en
alguna expresión de índice. Se comprobó en la tabla de documentos del
laboratorio: sus campos lógicos no participan en el índice
(`dbf_writer/PLAN.md`, sección 2).

- **Aplicado (fase 5a):** `Escritor` bloquea cada campo que aparece en la
  expresión o el filtro `FOR` de un tag (`Expresion::campos_usados`), y toda la
  tabla si algún tag no se entiende. `madriguera escribible` lo muestra.

## Red y CIFS

### 12. Cada lectura cuesta un viaje

Sobre SMB lo que cuesta es cada viaje de ida y vuelta. El lector CDX original
lee el archivo de una vez, porque decenas de saltos de posición salen más caros.

- **Aplicado:** los recorridos leen bloques de 256 KiB, y la lectura de varios
  registros agrupa los consecutivos en una sola petición. El tamaño del memo se
  guarda en caché en lugar de consultarlo por cada campo.

### 13. Montajes sin `serverino`

En un montaje CIFS sin la opción `serverino`, `X.FPT` y `X.fpt` son dos inodos
distintos con cachés separadas: lo que escribe un proceso por un nombre es
invisible para otro que lee por el otro (`dbf_writer/writer.py`, docstring).

- **Aplicado:** los archivos hermanos se resuelven por el nombre exacto que
  devuelve el listado del directorio. Si hay dos variantes que solo difieren en
  mayúsculas, se rechaza (`Error::Ambiguo`) en lugar de elegir una.
- **Pendiente:** detectar montajes sin `serverino` y avisar.

### 14. SMB aplica los bloqueos de forma obligatoria

En Linux local los bloqueos son consultivos, pero el servidor SMB los aplica:
un rango bloqueado por otro proceso puede hacer fallar incluso una **lectura**
con `EACCES`/`EPERM` (`dbf_writer/writer.py`).

- **Aplicado:** esos errores en lectura se convierten en `Error::Ocupado`
  («reintentar»), no en un error de permisos.

### 15. Detectar cambios por firma

La caché del CDX original se invalida por dispositivo, inodo, tamaño y fecha de
modificación (`cdx_reader.py`).

- **Aplicado:** `Firma` (tamaño + fecha), `Tabla::cambio()` y
  `Tabla::refrescar()`. La tabla toma una foto al abrirse.

### 16. Sin `mmap` sobre la red

- **Aplicado:** lecturas por posición (`pread` / `ReadFile` con offset).

## Escritura

Todo esto es para la fase de escritura; el motor actual solo lee.

### 17. El orden de escritura es la garantía

Sin transacciones, lo único que evita la corrupción es publicar el dato después
de que exista: primero el memo y `fsync`, luego el registro y `fsync`, y al
final el contador de la cabecera. Si el proceso muere a mitad, el archivo sigue
siendo válido (`dbf_writer/writer.py`).

### 18. Borrado lógico, nunca físico

`DELETE` marca el byte con `*`. No se hace `PACK`: desplazar registros invalida
índices y números de registro que otros procesos tienen en memoria. El `0x1A`
final se conserva como lo deja FoxPro.

### 19. Localizar por clave, releer bajo bloqueo

El número de registro no sirve como identidad en tablas vivas. Se localiza por
clave de negocio y se relee el registro una vez tomado el bloqueo
(`dbf_writer/PLAN.md`, sección 6).

### 20b. Los triggers del DBC no los ejecuta nadie más

VFP ejecuta los triggers de update, delete e insert del DBC en cada escritura;
en Sisclin son de integridad referencial (`__ri_update_sc0011()`,
`__ri_delete_sc0011()`) en sc0011, sc0015 y sc0017 (confirmado con
`DBGETPROP` en VFP 9). Quien
escribe los archivos directamente se los salta y puede dejar hijos huérfanos.
El `.dct` guarda además código viejo de procedimientos y propiedades que ya no
está enganchado a ninguna tabla (aparecen `__ri_*_sc0019` y `__ri_*_sc00f7`):
lo que cuenta son las propiedades vivas de cada objeto, no buscar texto en el
memo.

- **Aplicado (fase 5a):** el módulo `dbc` lee las propiedades (id 15 update,
  16 delete, 9 regla) y `Escritor` rechaza los cambios o bajas afectados. Una
  propiedad desconocida también bloquea.

### 20c. Cómo deja VFP los valores en blanco y los NULL

En las tablas reales y con `BLANK` en VFP 9: `T` en blanco son 8 bytes a cero;
`D`, `N`, `F` y `L` en blanco son espacios (un lógico en blanco es `0x20`, no
`F`). Poner `.NULL.` solo enciende el bit en `_NullFlags`: el campo conserva
sus bytes anteriores. El escritor hace lo mismo (`docs/vfp/5a_diferencial.prg`).

### 20d. VFP guarda un milisegundo menos

VFP calcula la fecha-hora como un double (día juliano más fracción del día) y
trunca los milisegundos: las 08:30:15 quedan como 30614999 ms. En las tablas
reales la mitad de los valores `T` terminan en 999. La fórmula
`floor(((J + s/86400) - J) * 86400000)` reproduce 673.879 de 673.925 valores.

- **Aplicado:** el escritor usa esa fórmula para horas en segundos exactos, y
  la lectura (JSON, CSV, Arrow, Python, servidor) muestra un valor terminado en
  999 ms como el segundo siguiente. Un `.999` auténtico escrito por otro
  programa se lee también redondeado; es el precio de mostrar bien la mitad de
  los datos.

### 20e. La clave CDX de una fecha-hora multiplica por 1/86400

- **Qué pasó:** los cuatro tags `T` reales (FHF_DV, FHI_DV de sc00fd, FH_TUR
  de sc1001, FEC_OPE de sc0030) fallaban en `validar-indice` en el último
  bit: unas 170.000 de 226.057 claves. Ni `J + ms/86400000` ni sus versiones
  redondeadas, truncadas o en precisión extendida de x87 las explicaban.
- **La fórmula:** VFP redondea al segundo y **multiplica** por el inverso:
  `(J·86400 + s) × (1/86400)`. Como `1/86400` no es exacto en un `double`, el
  producto queda a veces un ULP por debajo de `J + s/86400`. Coincide con las
  226.057 claves.
- **Cómo se encontró:** se compararon todas las claves reales con candidatas
  calculadas en aritmética exacta (`fractions`). El patrón de "un ULP menos
  cuando el redondeo sube más de ~0,24 ULP" era la huella del inverso.
- **Regla:** antes de buscar redondeos raros, probar `a × (1/b)`, que es como
  divide un compilador con optimizaciones agresivas.
- **Dato sucio:** en la copia de pruebas, sc1001 registro 142838 tiene `FH_TUR`
  vacío y el índice conserva una fecha de 2025-05-26: el CDX está
  desactualizado. `validar-indice` lo detecta con razón.

### 20f. VFP reutiliza los bloques de un memo

- **Qué se vio:** en los FPT de Sisclin y Sislab, entre el 94 % y el 100 % de
  los bloques están ocupados por memos vivos. Si VFP escribiera siempre al
  final, cada `REPLACE` dejaría el memo viejo huérfano y el porcentaje sería
  mucho menor. Además: ningún memo tiene largo 0 (un memo vacío es puntero 0),
  todos son de tipo 1 (también los binarios), el resto del último bloque son
  ceros y todos los FPT usan bloques de 64 bytes.
- **Aplicado (fase 5b):** si el memo nuevo cabe en los bloques del viejo, se
  sobrescribe en el sitio; si no, se añade al final y se avanza el siguiente
  bloque libre de la cabecera. Así el FPT queda como lo dejaría VFP.
- **Riesgo aceptado:** una sobrescritura en el sitio interrumpida deja ese memo
  a medias. Se eligió igualar a VFP antes que escribir siempre al final.
- **Algunos FPT** (sc0004, sc0005, SC0205A) terminan unos bytes antes de
  `siguiente × 64`: VFP no siempre rellena el último bloque. Para añadir solo
  importa que no haya datos *después* de ese punto; si los hay, se rechaza.
- **Confirmado con VFP 9 (`docs/vfp/5b_diferencial.prg`):** al acortar un
  memo en el sitio VFP escribe solo la cabecera de 8 bytes y los datos; lo que
  sobra del memo viejo se queda (`"otro"` sobre `"corto"` deja `otroo`). Al
  añadir, rellena el último bloque con ceros. Un memo vaciado deja el puntero
  a 0 y su bloque huérfano; NULL solo enciende el bit en `_NullFlags`.
- **Cómo se vio:** la primera vuelta del diferencial dio el DBF idéntico y el
  FPT distinto solo en esos restos (44 bytes), porque Madriguera rellenaba con
  ceros. Corregido, el FPT también es idéntico.

### 20g. Cómo mantiene VFP un CDX al cambiar una clave

- **Experimento (`docs/vfp/5c_experimento.prg`):** 200 `REPLACE` sobre un tag
  de claves de 100 bytes casi sin prefijo común (cinco por hoja, cuatro por
  nodo interior) y una copia del CDX tras cada uno. De ahí salieron las reglas
  de `cdx/escritura.rs`, que reproduce las 200 copias.
- **Lo esencial:** primero se borra la clave vieja y luego se inserta la
  nueva. Una hoja llena reparte claves con su hermana derecha por el corte de
  **bytes** más parecido (no por número de claves); si no caben en dos, se
  parte. Sin hermana derecha, la izquierda se llena todo lo posible. Los
  interiores se reparten a partes iguales, o en tres si no caben en dos. Las
  páginas nuevas van al final del archivo; las que se vacían salen del árbol
  pero no se reutilizan ni entran en ninguna lista libre.
- **Una hoja se reescribe sobre sí misma:** lo que estaba libre y sigue libre
  conserva sus bytes; lo que se deja de usar queda a 0.
- **Segundo experimento (`docs/vfp/5c_interiores.prg`)**, 300 inserciones en
  tres tags con claves de 60, 100 y 160 bytes, para los nodos interiores. Y
  una prueba diferencial (`docs/vfp/5c_diferencial.prg`, 302 operaciones en
  seis tags). Añadieron:
  - Al partir la raíz o un interior sin hermana derecha, la izquierda se
    queda con las entradas que caben en **488 bytes** (el espacio de una
    hoja), no en 500: con claves de 40, 9 de 10. Por eso hizo falta una clave
    de 40 para verlo; con 60, 100 y 160 da lo mismo.
  - Partido en tres, el nodo nuevo de en medio se queda con lo que sobra
    (5 → 2/1/2).
  - Los tags se actualizan en **orden de creación** (posición de su cabecera),
    no por nombre: decide qué páginas nuevas recibe cada uno.
  - Los hijos de una raíz partida y los interiores nuevos copian el atributo
    de la raíz o de su hermano sin el bit de raíz (5 → 4, 1 → 0).
  - El bit 0x04 de una hoja se enciende si le quedan menos de 8 bits de
    registro, o menos de los que necesitaba en memoria antes de partirse (sus
    claves más la nueva); se apaga si los bits crecen; si no, se conserva.
    VFP no lo usa al leer, pero sale en los bytes.
- **Restos de memoria:** tras la última entrada de un nodo interior, VFP deja
  lo que hubiera en su búfer (punteros, cabeceras de otras páginas). No se
  puede reproducir, así que las comparaciones ignoran esa cola; Madriguera la
  deja a 0.
- **Salvaguarda:** antes de escribir nada, el motor busca en cada tag la clave
  *vieja* que calcula para el registro. Si no está, o el motor no calcula la
  clave como VFP o el índice está desactualizado, y se rechaza el cambio.
  Simulando 17.200 cambios en 11 tablas de pruebas, eso destapó la lección
  20h.
- **Hojas anchas:** en tablas de millones de registros las entradas de hoja
  ocupan 5 bytes (28 bits de registro). La regla del ancho mínimo sigue
  valiendo.

### 20h. La clave de un campo entero no es un double

- **Qué pasó:** los tags sobre campos `I` (ID_TUR y NRO_TUR de sc1001) fallaban
  enteros en `validar-indice`. Su clave mide 4 bytes, no 8: VFP guarda el
  `i32` con el bit de signo invertido, en big-endian (1 → `80 00 00 01`). El
  motor calculaba el double y lo cortaba a 4 bytes.
- **Aplicado:** un tag numérico con clave de 4 bytes se codifica así, al leer y
  al escribir. Las búsquedas por esos tags, que antes no encontraban nada por
  índice, ahora sí.

### 20i. Un alta de VFP, byte a byte

- **Qué se vio** (`docs/vfp/5c_altas.prg`, 40 altas de seis formas): un campo
  que no se da queda en blanco como en 20c (espacios en `C N F D L`, ceros en
  `I B Y T`, puntero de memo a 0) y, con `SET NULL OFF`, no es NULL aunque lo
  admita. El registro se escribe en `cabecera + n × longitud` seguido de un
  `0x1A`, aunque la tabla vacía no lo tuviera. En la cabecera cambian el
  contador (bytes 4–7) y, en el descriptor del autoincremental, el siguiente
  valor (bytes 19–22): el registro toma el valor que había y la cabecera
  suma el paso. Un tag sobre un campo que admite NULL (opción `0x02`) guarda
  claves con un byte más: `0x80` y la clave normal, o todo ceros si es NULL.
- **Aplicado:** `Escritor::agregar` y la clave con marca de NULL, también al
  leer y al validar. `Tabla::refrescar` no relee la cabecera: el alta lee el
  contador y el autoincremental del archivo.
- **Cuidado al anotar experimentos:** `B(2)` solo muestra 2 decimales; VFP
  guarda el double entero. Para repetir un experimento, el valor sale del DBF
  de VFP, no de su `STR()`.

### 20j. Dónde bloquea VFP: bytes virtuales cerca de los 2 GB

- **Qué se vio** (`docs/vfp/6_bloqueos.prg` en VFP 9, sondeado desde Linux con
  `docs/vfp/6_bloqueos.py`): VFP nunca bloquea los bytes de los datos, sino un
  byte "virtual" por objeto, todos exclusivos:

  | qué | archivo | offset |
  |---|---|---|
  | registro `n` (`RLOCK`, y al escribirlo) | DBF | `0x7FFFFFFE - n` |
  | cabecera (`RLOCK("0")`, y en un alta) | DBF | `0x7FFFFFFE` |
  | `FLOCK()` | DBF | `0x799999AD..0x7FFFFFFE` en la tabla de prueba |
  | índice, al actualizar claves (también en altas) | CDX | `0x7FFFFFFE` |
  | memos, al escribir uno | FPT | `0x40000000` |

  El offset del registro no depende de la longitud del registro (1, 2, 5, 6,
  9 y 300 lo confirman). Un `REPLACE` sin transacción suelta el bloqueo
  automático al terminar; dentro de una transacción se retienen hasta el
  final. Un `DELETE` solo bloquea el registro. Una alta bloquea la cabecera,
  el CDX y, con memo, el FPT. El DBC no se bloquea. Con `USE EXCLUSIVE` (y
  `OPEN DATABASE EXCLUSIVE`) los archivos no se pueden ni abrir: `EBUSY` en
  Linux (violación de compartición en Windows).
- **Por eso** el `dbf_writer` anterior, que bloqueaba los bytes del registro,
  no se excluía con VFP y además impedía leer (lección 14).
- **En Linux,** los bloqueos POSIX clásicos (`fcntl F_SETLK`, `lockf`) se
  sueltan todos al cerrar cualquier descriptor del archivo en el proceso. Los
  OFD (`F_OFD_SETLK`) son de cada apertura: probado sobre CIFS, chocan entre
  dos aperturas del mismo proceso y sobreviven al cierre de otra.
- **Pendiente:** la fórmula del rango de `FLOCK()` (107.374.162 bytes en una
  tabla con registros de 19 bytes); el motor no lo necesita para excluirse con
  `RLOCK`, porque lo cubre.

### 20k. Bloquear no basta: el contador de cambios del CDX

- **Qué pasó:** la primera prueba de convivencia (`docs/vfp/6_convivencia.prg`,
  60 s de VFP y Madriguera escribiendo a la vez en `dif6c`) dejó el CDX roto:
  claves que faltan o sobran en los cuatro tags, y VFP sin encontrar 1480
  registros por `SEEK`. Los bloqueos sí se respetaban.
- **Por qué:** VFP guarda páginas del índice en memoria. Para saber si otro
  las cambió usa un contador en los bytes 8 a 11 de la cabecera del CDX
  (big-endian): lo incrementa en cada operación que cambia el índice de una
  tabla abierta compartida (7576 tras la prueba, a uno por escritura), y lo
  compara al bloquear el índice. Madriguera no lo tocaba, así que VFP seguía
  usando sus páginas viejas y escribía encima de las de Madriguera. Con la
  tabla en exclusiva no lo toca: por eso los experimentos de la fase 5c, todos
  en exclusiva, no lo mostraron.
- **Además:** sobre CIFS el tamaño de `stat` puede tener hasta `actimeo`
  (1 s) de antigüedad. Un alta lo vio desfasado, y el editor del CDX podía
  colocar una página nueva donde VFP acababa de poner otra.
- **Aplicado:** cada escritura del CDX incrementa el contador; el tamaño del
  DBF, el CDX y el FPT se mide leyendo desde el de `stat` hasta el final. Las
  repeticiones de los experimentos en exclusiva comparan sin esos 4 bytes.

### 20l. VFP ve los bloqueos de Linux, y espera el del índice sin límite

- **Qué se vio** (`docs/vfp/6_respeto.prg` y `6_respeto.py`, en `dif6e2`):
  con la tabla abierta compartida por VFP, Linux bloqueó sobre CIFS el
  registro 5 (OFD), el 6 (POSIX), la cabecera (OFD) y el CDX (OFD). VFP no
  consiguió `RLOCK` del 5 ni del 6, ni la cabecera, ni `FLOCK`, y falló cada
  intento en unos 0,34 s. El registro 7, que nadie bloqueaba, sí lo consiguió.
  El `REPLACE` de un campo indexado se quedó esperando el CDX 69,9 s, sin
  error y con la ventana «no responde». Terminó un segundo después de que
  Linux soltara los bloqueos.
- **Por qué importa:** `SET REPROCESS` no limita la espera del índice.
  Mientras Madriguera tenga el CDX, todo VFP que cambie una clave se congela.
  Hay que soltarlo cuanto antes.
- **Ojo:** una prueba solo desde Linux, sobre un archivo que acaba de crear,
  parece decir que el bloqueo no llega al servidor: otro proceso escribe en
  el rango bloqueado. Es porque el cliente CIFS se queda los bloqueos cuando
  tiene el archivo en exclusiva (lease). Con VFP dentro, sí los envía.
- **Además** (`docs/vfp/6_pasos.prg`): VFP y Madriguera escribieron por turnos
  150 pasos sobre la tabla abierta por VFP. No hubo caídas, y el índice
  terminó correcto, con 274 entradas por tag. Por tanto, la caída de
  `dif6c2` viene de escribir a la vez, no del formato de lo que escribe
  Madriguera.

### 20m. Linux manda ceros encima de lo que otro equipo acaba de escribir

- **Qué pasó:** en la prueba de convivencia instrumentada (`dif6g`, `dif6h`
  y `dif6m`), VFP dio de alta uno o varios registros y, justo después,
  Madriguera dio de alta el suyo. En el servidor, los de VFP quedaron a
  ceros desde donde acababa el archivo antes hasta donde empezó a escribir
  Madriguera, aunque el CDX de VFP los tenía bien. Se comprobó leyendo con
  `O_DIRECT`, sin la caché de Linux. Es lo que rompió el CDX y tumbó a VFP
  en `dif6c2`: lo mismo pisaba páginas que VFP acababa de añadir.
- **Aislado con `docs/vfp/6_hueco.prg` y `6_hueco.py`:** VFP da de alta un
  registro en una tabla compartida, y Linux escribe tras el final o cambia un
  byte de la última página, sin alargar el archivo. El registro de VFP está
  bien antes de que Linux escriba, y queda a ceros después.
  - Con la carpeta montada `cache=strict` (lo normal) no lo evitan ni
    `statx(AT_STATX_FORCE_SYNC)`, ni `posix_fadvise(DONTNEED)`, ni
    `ftruncate` al tamaño real (`dif6j`, `dif6k`).
  - Abrir de nuevo el archivo tras bloquear sí funcionó en el experimento
    (`dif6l`), pero falló en la prueba larga (`dif6m`): la apertura nueva
    llegaba milisegundos después y Linux seguía con lo que sabía.
  - Montada con `cache=none`: 8 de 8 rondas intactas, escribiendo sin más
    (`dif6n`).
- **Por qué:** el cliente CIFS de Linux (netfs) guarda por archivo un
  `zero_point`: da por hecho que más allá el servidor solo tiene ceros, y
  al escribir manda la página con esos ceros. Un cambio de tamaño solo lo
  baja, nunca lo sube (`include/linux/netfs.h`, `netfs_resize_file`). Con
  `cache=none` no hay páginas: cada escritura va tal cual. Encaja con la
  recomendación de siempre para FoxPro en red: que los clientes no guarden
  copia.
- **Aplicado:** en Linux, el escritor no escribe (con `--aplicar`) en una
  carpeta montada por CIFS sin `cache=none`: lo dice y para. Simular sí se
  puede. Además, con los bloqueos tomados comprueba con `statx`
  (`AT_STATX_FORCE_SYNC`) que el sistema ve el tamaño real. El tamaño de un
  archivo abierto también se pide así: con `cache=none`, el que guarda Linux
  puede venir de un listado de la carpeta, que Windows actualiza tarde (se
  vio 0 bytes en un archivo de 10 KB recién copiado).
- **Montaje:** `cache=none` en las opciones de la carpeta en `/etc/fstab`.
  Para probar sin tocar el montaje de siempre, un segundo montaje:
  `sudo mount -t cifs //servidor/Sistemas /mnt/sistemas_nc -o
  credentials=…,uid=…,gid=…,iocharset=utf8,cache=none`.
- **Las copias de las pruebas** leen con `O_DIRECT`: con caché, una lectura
  normal da ceros donde otro equipo acaba de escribir (por eso en `6_pasos`
  aparecían altas de VFP «vacías»). Sobre CIFS, `O_DIRECT` solo funciona
  alineado (offset, longitud y memoria).

### 20. Lo que falta comprobar

- Por qué VFP se cayó en `dif6c2`, si los bloqueos se excluyen (20l) y por
  turnos todo funciona. Puede que VFP lea páginas del CDX sin bloquearlo.
- Escribir mientras FoxPro escribe a la vez.
- El formato de `V`/`Q` (no hay campos de esos tipos en las tablas reales).
- Tags `FOR`, `UNIQUE` y descendentes al escribir: siguen bloqueados (también
  las altas en sus tablas).
- El blanco de `G`, `W`, `V` y `Q` en un alta: esas tablas no admiten altas.

### 26. Integridad referencial del DBC: manda el código, no RIINFO

Medido con `docs/vfp/8_ri.prg` (DBC sintético `dif8` con el código RI
generado por `ri::generar` y cargado con `APPEND PROCEDURES`) y el código de
Sisclin.

- **El código manda.** En Sisclin, `sc0011`, `sc0015` y `sc0017` tienen
  triggers `__ri_update_X()` / `__ri_delete_X()`, y sus relaciones tienen
  RIINFO vacío (ignorar). Pero los procedimientos almacenados son los del
  asistente RI de VFP 9 y hacen cascada: borrar un `sc0011` da de baja sus
  `sc0012` y `sc0014` con el mismo `NUM_DOC`, y cambiar `NUM_DOC` lo
  propaga. RIINFO solo lo usa el asistente para generar el código.
- **Qué dispara cada trigger:** `DELETE` el de delete; `REPLACE` (con la
  clave o sin ella) el de update; **`RECALL` el de insert**, no el de
  update. `RECALL` no recupera los hijos. Con la clave igual, el trigger de
  update del asistente no hace nada.
- **Baja en cascada, por Process Monitor:** VFP bloquea el registro del
  padre; abre las hijas y bloquea uno a uno los hijos vivos (`SEEK` +
  `SCAN WHILE` por el tag de la hija); escribe todos los hijos (juntando
  los contiguos en una escritura), suelta sus bloqueos y cierra las hijas;
  al final escribe el registro del padre y lo suelta. No bloquea ni toca
  ningún CDX: una baja no cambia claves.
- **Diferencial:** la baja en cascada de Madriguera sobre `dif8\b` deja
  `p`, `h1` y `h2` (y sus CDX y el DBC) idénticos byte a byte a la de VFP
  sobre `dif8\a`, fecha de cabecera incluida.
- **Aplicado:** `ri.rs` reconoce el código del asistente letra por letra
  (sin comentarios, mayúsculas ni espacios); si alguien lo toca, la tabla
  sigue bloqueada. Con un trigger reconocido:
  - los cambios se permiten en todos los campos; cambiar la clave de la
    cascada de update la propaga a los hijos (lección 29);
  - `borrar` da de baja los hijos como VFP, tomando a la vez los bloqueos
    del registro y de todos los hijos, y escribiendo los hijos antes que
    el registro. Exige que las hijas estén en la misma carpeta, admitan
    bajas, no tengan su propia cascada y tengan el tag del código;
  - un trigger de update ya no bloquea las bajas ni `RECALL`, y uno de
    insert bloquea `RECALL`.
- **Pendiente:** una baja en cascada con VFP trabajando a la vez en las
  hijas (probado solo con bloqueos simulados en las pruebas).

### 27. Relaciones: el objeto `Relation` cuelga de la hija

Medido en los DBC de Sisclin y Sislab.

- **Formato:** el `PARENTID` de un objeto `Relation` es la tabla **hija**.
  Propiedad 13: tag de la hija; 18: nombre de la tabla padre; 19: tag del
  padre. `RIINFO` son tres letras (update, delete, insert: `C`, `R` o `I`).
  Las relaciones borradas siguen en el DBC con la marca de borrado: en
  Sisclin, la de `sc0019 → sc0020`.
- **Pocas y distintas del código:** Sisclin tiene 4 relaciones vivas y
  Sislab ninguna. Las cascadas del código RI (lección 26), como
  `sc0011 → sc0012`, no tienen objeto `Relation`. Sislab y los vínculos
  entre sistemas solo se pueden declarar a mano.
- **Tags compuestos:** `sc0015 → sc0016` une `num_bol` con el tag
  `num_bol+cod_ser` de la hija. VFP sigue la relación con `SEEK` y
  `SET EXACT OFF`: busca la clave del padre como prefijo, y del hijo al
  padre basta el principio de la clave.
- **Los puentes entre sistemas no guardan la clave igual:** la guía de
  laboratorio de Sisclin (`sc00l01.CI_GC`) guarda el número de orden sin
  ceros a la izquierda (`193398`), y Sislab (`SC0020.NUM_DOC`) con diez
  cifras (`0000193398`). Por eso una clave declarada puede ser una
  expresión de VFP (`PADL(ALLTRIM(CI_GC),10,"0")`). Medido con
  `validar-relaciones` en las copias de pruebas: casan 7154 guías; de las
  que no, 11295 tienen la orden en blanco y el resto son órdenes que ya no
  están en Sislab o que la copia aún no tiene.
- **Aplicado:** `relaciones.rs` junta las relaciones del DBC (solo las
  vivas), las cascadas del código RI que no estén ya en el DBC y las
  `[[relacion]]` de la configuración, y navega con la semántica de `SEEK`.
  `validar-relaciones` cuenta los hijos sin padre.

### 28. Escribir por SQL sobre un DBF: lo que el protocolo no da hecho

Medido al implementar la escritura por SQL (fase 10) sobre
datafusion-postgres 0.19 y DataFusion 55.

- **Sin transacciones:** un DBF no puede deshacer. Fingir un `ROLLBACK`
  dejaría a la aplicación creyendo que no escribió nada. Madriguera lo
  rechaza (`25P02`) si en la transacción ya se escribió algo.
- **El gancho de transacciones da por cerrada la transacción con
  `ROLLBACK TO SAVEPOINT`:** hay que contestarlo antes, sin terminarla.
  Sin eso, lo escrito después de un punto de guardado no constaba como
  escrito en la transacción.
- **Los ganchos no reciben el formato de resultado del portal:** un
  `RETURNING` en binario (tokio-postgres pide binario) se codificaría mal.
  El manejador de consultas lo deja en los metadatos de la conexión antes
  de delegar.
- **Etiquetas de filas afectadas:** datafusion-postgres solo las da para
  `INSERT`; `UPDATE` y `DELETE` se contestan con `UPDATE n` / `DELETE n`
  propios, que Laravel necesita para saber si un `save()` tocó algo.
- **`_recno` en el `WHERE`:** sin leerlo directamente, cada `UPDATE … WHERE
  _recno = ?` de Eloquent recorría la tabla entera.
- **Aplicado:** `sql/escritura.rs` (gancho propio delante de los demás) y
  el plan `_recno` de `sql/proveedor.rs`.

### 29. Cascada de update: la clave nueva a los hijos vivos

Medido con `docs/vfp/11_ri_update.prg` en `SoporteTi\dif11` (DBC `RID`:
`p`; `h1` con tag `num` y un hijo borrado; `h2` con tag `num` y otro
compuesto `num+STR(lin,3)`), con el código RI que genera Madriguera.

- **Qué hace VFP** (`REPLACE num WITH "P7"` en P2, tabla compartida): pasa
  la clave nueva a los hijos vivos de las dos hijas, en orden físico. El
  hijo borrado se queda con la clave vieja (`SET DELETED ON` en el
  trigger). Todo va dentro de `BEGIN TRANSACTION`: si un hijo no se puede
  bloquear, no se escribe nada.
- **Padre borrado:** cambiar la clave de un registro borrado no la propaga
  (copia `d`: `DELETE` de P4 y después `REPLACE num WITH "P9"`; los hijos
  vivos de P4 siguen con `P4` y sus CDX no cambian).
- **Contador de cambios del CDX** (lección 20k): el del padre sube **2**
  con un solo `REPLACE`, y el de cada hija sube uno por hijo cambiado
  (`h1` 3, `h2` 2). Sin trigger, el mismo `REPLACE` sube uno.
- **Diferencial:** el mismo cambio de Madriguera sobre una copia de la base
  deja `p`, `h1`, `h2`, sus CDX y el DBC idénticos byte a byte a los de VFP
  sobre `dif11\a`. La primera vez solo diferían los contadores.
- **Aplicado:** `cambiar` con la clave de una cascada abre las hijas,
  busca los hijos vivos con la clave vieja (por un tag que sea el campo o
  empiece por `campo+`, o recorriendo la tabla), prepara en memoria el
  registro, los hijos y todos los CDX, toma a la vez los bloqueos de todo,
  comprueba que nada cambió y escribe en el orden de VFP. Se
  rechaza si una hija no admite cambios o tiene su propio trigger de update
  sobre ese campo, si la clave es NULL o si los campos no son de texto de
  la misma longitud. El informe lista los hijos en `cascada`.
- **Real** (copia de pruebas): `sc0011.NUM_DOC` → `sc0012` (1 hijo) y
  `sc0015.NUM_BOL` → `sc0016` (13 hijos, tag compuesto), cambiados y
  devueltos a su valor; los índices validan.
- **Orden** (Process Monitor, copia `c`, P3 → P8): VFP bloquea el
  registro del padre y el CDX del padre, y luego, hija por hija, los
  registros de los hijos y el CDX de la hija. Lo retiene todo hasta el
  final de la transacción, y entonces escribe sin `fsync`: los registros de
  `h1` y `h2`, el contador del CDX del padre (aún sin páginas), el
  contador y las páginas de los CDX de `h1` y `h2`, y suelta los bloqueos
  de las hijas y el del CDX del padre. Solo después escribe el registro del
  padre, vuelve a bloquear su CDX, escribe sus páginas y su contador (el
  segundo incremento), y suelta el CDX y el registro.
- **Aplicado al orden:** Madriguera toma todos los bloqueos de una vez
  (mismo efecto: nadie ve un estado intermedio) y escribe en el orden de
  VFP: registros de las hijas, sus CDX, el registro del padre y su CDX.

### 30. Tags descendentes, `FOR` y `UNIQUE`: lo que hace VFP

Medido con `docs/vfp/12_indices.prg` en `SoporteTi\dif12`: tabla libre de
600 registros (los de recno múltiplo de 25, borrados), siete tags (normal,
dos descendentes, `FOR act`, `FOR !DELETED()`, `UNIQUE` y uno con NULL) y
diez operaciones de VFP con la tabla compartida, cada una en su copia.

- **Descendentes: el árbol es ascendente.** VFP guarda las claves de un
  tag `DESCENDING` en orden ascendente, como en cualquier tag, y lo lee al
  revés: con claves iguales, el registro mayor sale primero (`600 450 300
  150`). El lector de Madriguera suponía un árbol descendente: validaba
  esos tags como «fuera de orden» y buscaba mal en ellos. Ninguna tabla de
  Sisclin ni Sislab tiene tags descendentes, por eso no se había visto.
- **`FOR`:** la clave entra o sale del tag cuando el filtro cambia al
  cambiar un campo; un alta solo entra si lo cumple; `DELETE` y `RECALL`
  sacan y meten la clave en un tag `FOR !DELETED()`. El orden de escritura
  es el de siempre: registro, después el CDX.
- **`UNIQUE`:** al cambiar la clave de un registro, VFP quita su entrada si
  la tenía, **sin poner en su lugar otro registro con la misma clave**, y
  mete la nueva solo si ningún registro la tiene ya. Un alta igual. Por eso
  un tag `UNIQUE` puede quedarse sin una clave que sigue en la tabla (el
  1 pasa de C001 a Z001 y C001 desaparece del tag, aunque 151, 301 y 451 la
  tienen); no se puede reconstruir recorriendo la tabla.
- **El bit 0x04 al partir una raíz hoja:** la hoja izquierda conserva el
  0x04 de la raíz vieja (atributo 7 → 6) si los bits de registro no crecen;
  la derecha, no. Salió en las 300 altas, en `FACT` y `UCOD`.
- **Diferencial:** las diez operaciones hechas por Madriguera sobre la copia
  sin tocar dan los DBF idénticos y los CDX idénticos salvo la cola de los
  nodos interiores (lección 20g), con el contador de cambios incluido. El
  orden de cada tag leído por Madriguera coincide con el de `SET ORDER` en
  VFP en las once copias.
- **Aplicado:** el lector recorre los descendentes al revés; `EditorCdx` no
  necesita nada para ellos. `CambioClave` admite claves que entran o salen
  (filtro), `UNIQUE` sigue la regla de VFP y `borrar`/`recuperar` mantienen
  los tags con `DELETED()`. Los tags `FOR` y `UNIQUE` se pueden pedir por su
  nombre (`buscar --tag`), y `validar-indice` comprueba que un `UNIQUE` no
  repite claves. La búsqueda por campo y el SQL siguen sin usarlos.
- **Pendiente:** `UNIQUE` con `FOR` (se rechaza) y la baja en cascada del
  RI con tags `FOR … DELETED()` en el padre o las hijas (se rechaza).

### 31. VFP lee el año 0000 como 1900

- **Qué pasó:** `sc00l01` tiene cuatro registros con `FEC_GC` `0000MMDD`
  (por ejemplo `00001002`, el 2 de octubre de un año que falta). El índice
  `FEC_GC` que mantiene VFP tiene para ellos el día juliano de 1900-10-02,
  1900-10-09, 1900-10-29 y 1900-10-16: VFP lee el año 0000 como 1900. El
  motor lo leía como el año 0, así que `validar-indice` marcaba ese tag como
  fuera de sincronía, y Python, que solo tiene fechas de los años 1 a 9999,
  no podía leer la tabla entera (`ValueError: year 0 is out of range`).
- **Aplicado:** el año 0000 de un campo `D` se lee como 1900, al leer la
  tabla y al calcular claves de índice. En Python, una fecha que Python no
  puede representar es un `Invalido`, nunca una excepción que tumbe la
  lectura.
- **Pendiente:** solo está medido el año 0000. Los años 0001–0099 de un
  campo `D` no aparecen en los datos y no se sabe si VFP también los
  desplaza.

### 32. Abrir para escribir mientras VFP escribe: reintentar, no bloquear

- **Qué pasó** (pagos de aseguradoras en la copia de pruebas, 2026-12-14):
  el worker VFP acababa de dar de alta líneas en `SC0022` y, un segundo
  después, Madriguera abrió la tabla para escribir. Al leer el CDX para
  saber qué tags mantener, el índice cambió a mitad de la lectura
  (`ArchivoCambio`) y la tabla quedó como no escribible
  (`EscrituraNoPermitida: no se pudo leer el índice`).
- **Por qué:** abrir para escribir lee el índice sin bloqueos; si VFP lo
  cambia a la vez, esa lectura no vale. No dice nada de la tabla, solo del
  momento.
- **Aplicado:** `Escritor::abrir` vuelve a abrir hasta 5 veces (aún no ha
  escrito nada) y, si el índice sigue cambiando, devuelve `ArchivoCambio`
  para que quien llama reintente, en vez de dar la tabla por no escribible.

## Operación

### 21. Pruebas y producción, separadas por configuración

La configuración rechaza que la carpeta de pruebas y la de producción
resuelvan a la misma ruta (`app/config.py`, `dbf_writer/README.md`).

- **Aplicado:** `prueba_de` en la configuración de fuentes; solo una fuente de
  pruebas puede tener `modo = "escritura"`.

### 22. El mismo nombre de archivo no es la misma tabla

Los dos sistemas tienen archivos con el mismo nombre y contenido distinto. La
carpeta de origen forma parte de la identidad
(`docs/ESQUEMA_FUENTES_SICLIN_SISLAB.md`).

- **Aplicado:** las tablas se nombran `fuente.tabla`.

### 23. Las relaciones entre sistemas son lógicas

Los vínculos entre la clínica y el laboratorio no están declarados en ningún
DBC.

- **Aplicado (fase 9):** `[[relacion]]` en la configuración, con
  `fuente.tabla.campo` en cada extremo, también entre fuentes distintas.
  Desde una copia de pruebas se leen las copias de pruebas de los dos lados
  (lección 27).

### 25. Un archivo abierto puede bloquear el mantenimiento de FoxPro

En Windows, `USE ... EXCLUSIVE`, `PACK` y `REINDEX` necesitan que nadie más
tenga abierto el archivo. Un proceso de larga duración (un servicio ETL, una
API) que deja las tablas abiertas puede impedir el mantenimiento nocturno del
sistema FoxPro.

- **Aplicado:** en Python, `Tabla.cerrar()` y `with madriguera.abrir(...)`;
  la documentación pide cerrar las tablas que no se usan.
- **Aplicado en el servidor:** las tablas sin uso se cierran a los
  `cerrar_inactivas_segundos` (30 por omisión).
- **Pendiente:** comprobarlo contra VFP real en la red.

### 24. Los datos reales no salen de su servidor

Son datos clínicos. Las pruebas del motor usan tablas sintéticas; `.gitignore`
excluye cualquier `.dbf`, `.cdx`, `.fpt` o `.dbc`.
