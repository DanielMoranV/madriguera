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
- **Pendiente:** reservar valores al escribir (fase de escritura).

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
- **Pendiente de verificar contra datos reales:** las codificaciones de claves
  numéricas, de fecha, de fecha y hora y de campos `I`, el orden del texto de
  la expresión y el filtro `FOR`, y la colación (solo `MACHINE`; con `GENERAL`
  la verificación detecta la diferencia). Se comprueba con
  `madriguera validar-indice`.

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

### 20. Lo que falta comprobar

- Que los rangos que bloquea el escritor sean **los mismos** que bloquea
  FoxPro. Si no lo son, los bloqueos no se excluyen entre sí.
- Escribir mientras FoxPro tiene la tabla abierta.
- El formato de `V`/`Q` (no hay campos de esos tipos en las tablas reales).
- Tags `FOR`, `UNIQUE` y descendentes al escribir: siguen bloqueados (también
  las altas en sus tablas).
- El blanco de `G`, `W`, `V` y `Q` en un alta: esas tablas no admiten altas.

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

- **Pendiente (fase 3):** relaciones declaradas en un archivo por fuente, además
  de las que vengan de un DBC.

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
