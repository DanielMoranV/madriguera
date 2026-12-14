# Diseño de Madriguera

## Objetivo

Un motor que lea y escriba tablas Visual FoxPro (DBF, memos FPT,
índices CDX y contenedores DBC) de forma rápida y fiel al formato, desde Windows
o Linux, con los archivos en disco local o en una carpeta compartida de la red
local, y sin depender de ningún sistema concreto.

No es un framework web ni ejecuta código FoxPro. Es la capa de almacenamiento.

## Principios

1. **Fiel al formato y tolerante con los datos.** Una estructura inválida es un
   error; un dato dañado dentro de un campo, no (`Valor::Invalido`).
2. **Los archivos son de otro.** El sistema FoxPro sigue escribiendo. El motor
   nunca confía en su propia caché sin comprobar la firma del archivo.
3. **Pensado para la red.** Lo que cuesta es cada viaje de ida y vuelta.
4. **Genérico.** Todo se deduce de los archivos; lo específico de cada
   instalación vive en la configuración de fuentes, fuera del motor.
5. **Escribir, con las mayores garantías:** cada operación se valida byte a
   byte contra Visual FoxPro 9 real antes de habilitarla. Se escribe en
   copias de pruebas y, en producción, solo en las tablas y con las
   operaciones que la configuración declara, siempre con auditoría.

## Arquitectura

```text
es         E/S por posición, firma de archivos, nombres sin distinguir mayúsculas
codepage   decodificación de textos según la marca de la cabecera
dbf        cabecera, campos, valores, registros, recorridos
memo       FPT y DBT
fuentes    varias carpetas o DBC con nombre, validación pruebas/producción
expr       parser y evaluador de expresiones VFP (claves de índice, filtros)
cdx        búsqueda exacta, por prefijo y por rango
dbc        objetos y propiedades (triggers, reglas, relaciones, código)
ri         reconoce el código de integridad referencial del asistente de VFP
relaciones del DBC, del código RI y declaradas; navegación y comprobación
escritura  altas, cambios, memos, baja y recuperación, cascadas RI (fases 5–12)
cdx        mantenimiento al cambiar claves y en altas (fases 5c y 12)
bloqueo    bytes de bloqueo de VFP 9: OFD en Linux, LockFileEx en Windows (fase 6)
auditoria  informe de cada escritura y registro JSONL
---------- pendientes ----------
colacion   GENERAL y otras
dbc        nombres largos de campos
```

Fuera del núcleo: `madriguera-cli` (CLI), `madriguera-py` (Python) y
`madriguera-servidor` (HTTP/JSON y protocolo PostgreSQL con DataFusion).

### E/S

`es::Origen` es un trait con lectura por posición y firma. Hoy tiene una
implementación, `Archivo`, que sirve para disco local, unidades de red y rutas
UNC en Windows, y montajes CIFS en Linux. El trait permite añadir después un
cliente SMB integrado, que no dependería de cómo esté montada la carpeta.

- Sin `mmap`: sobre la red, un archivo truncado por otro proceso puede tumbar
  el proceso.
- Errores de bloqueo (`EACCES`/`EPERM` en lectura sobre CIFS; violación de
  bloqueo en Windows) y la tabla abierta en exclusiva por otro (`EBUSY` sobre
  CIFS, violación de compartición en Windows) se informan como
  `Error::Ocupado`.
- `ArchivoEscritura::intentar_bloquear` bloquea un rango sin esperar: OFD en
  Linux (de cada apertura, no del proceso), `LockFileEx` en Windows. Es el
  único `unsafe` del motor.

### Tablas

`Tabla` toma una foto al abrirse: el número de registros queda fijo hasta
`refrescar()`. Así, un recorrido no ve registros a medias que otro proceso esté
añadiendo. El conteo por omisión es físico (ver `LECCIONES.md`, 1).

## Fuentes múltiples

Una **fuente** es una carpeta (y opcionalmente un DBC) con nombre. Las tablas
se nombran `fuente.tabla`, de modo que dos sistemas con archivos del mismo
nombre no se confunden. Ver `madriguera.ejemplo.toml`.

Reglas de la configuración:

- `modo = "escritura"` exige `prueba_de`: es una copia de pruebas.
- Una fuente de pruebas no puede resolver a la misma carpeta que su producción
  ni que ninguna fuente `produccion`.
- `modo = "produccion"` exige `permisos` (tabla → operaciones) y `auditoria`.
  Lo que no está en `permisos` se rechaza antes de bloquear nada, también las
  cascadas del RI hacia tablas sin el permiso. El propio escritor anota cada
  escritura en la auditoría de la fuente, así que ninguna superficie se la
  salta. Una copia de pruebas puede declarar los mismos `permisos` para
  probar con las mismas reglas.
- Las relaciones salen del DBC (objetos `Relation` y código RI) y de las
  `[[relacion]]` de la configuración, que pueden unir dos fuentes (fase 9).

## Comunicación con el exterior

Los archivos están en disco local o en la red local, así que algún proceso del
motor corre dentro de esa red. Lo que viaja a los clientes son resultados, no
archivos.

| Forma | Para qué | Estado |
|---|---|---|
| Librería Rust | Núcleo | **fase 1** |
| CLI `madriguera` | Diagnóstico, exportación, scripts, escritura en pruebas | **hecha** (`inspeccionar`, `volcar`, `fuentes`, `indices`, `buscar`, `validar-indice`, relaciones, `escribible`, `cambiar`, `agregar`, `borrar`, `recuperar`) |
| Librería Python (PyO3, wheels Windows/Linux) | ETL, FastAPI; resultados en Arrow | **fase 3** (`crates/madriguera-py`) |
| API en C (cdylib + header) | .NET, Go, otros lenguajes | pendiente |
| Servidor LAN: protocolo PostgreSQL | SQL desde psql, Laravel, psycopg, pandas; escritura en pruebas | **fases 4 y 10** (`sql` en `[servidor]`; DBeaver y Power BI sin probar) |
| Servidor LAN: HTTP/JSON | Búsquedas puntuales, exportación, escritura en pruebas | **fases 4 y 7** (`madriguera-servidor`, ver [SERVIDOR.md](SERVIDOR.md)) |
| Servidor LAN: Arrow Flight | Transferencias masivas | opcional |

**Escritura remota.** Por la API HTTP (registro por número, `simular`,
`si_coincide` para concurrencia optimista) y por SQL (`INSERT`, `UPDATE`,
`DELETE`, fase 10), con los mismos permisos por cliente y fuente, campos
ocultos y auditoría (valor anterior y nuevo, cliente). Falta la clave de
idempotencia.

**Avisos de cambios** (pendiente). inotify no funciona sobre CIFS, así que el
método general sería sondear la firma de cada tabla y emitir los registros
nuevos o cambiados. En Windows se puede añadir la notificación nativa de
cambios.

### Despliegue en la red local

- **A. En el servidor de aplicaciones, contra la carpeta compartida.** Funciona,
  pero cada lectura paga la latencia de SMB.
- **B. En el servidor de archivos.** Disco local, sin latencia de SMB. Si es
  Windows, los bloqueos del motor y los de los clientes FoxPro que entran por
  SMB los gestiona el mismo sistema. Lo ideal para uso intenso.
- **C. Mixto.** Servidor en B; los procesos que necesitan velocidad usan la
  librería directamente.

**Seguridad del servidor.** Solo interfaces de la red local; tokens por cliente;
permisos por fuente; TLS recomendado si viajan datos personales.

## Fases

1. **Lectura de tablas** — *hecha*. DBF, FPT/DBT, codepages, `_NullFlags`,
   diagnóstico, fuentes múltiples, CLI. CI en Windows y Linux.
2. **Índices CDX en lectura** — *hecha y validada con datos reales*:
   `validar-indice` sobre las 141 tablas con CDX de las copias de pruebas
   de Sisclin y Sislab (diciembre de 2026) da 134 sin ninguna diferencia;
   en las otras 7, uno o pocos registros no tienen entrada o tienen la
   clave de otro, en tags cuyos demás registros cuadran (ver
   [Pendiente](#pendiente)).
   Claves de carácter, numéricas y de fecha; búsqueda exacta, por prefijo y por
   rango; tags descendentes; evaluador de expresiones (UPPER, STR, DTOS, PADL,
   BINTOC, IIF…); toda clave encontrada se comprueba contra el registro; modo
   `verificar` y validación completa de tags. Los tags `FOR` y `UNIQUE` se
   leen pidiéndolos por su nombre (fase 12). Quedan para más adelante: colación
   `GENERAL`, índices `.IDX` sueltos y CDX no estructurales.
3. **Consultas y bindings.**
   - *Hecho:* librería Python (`madriguera`, rueda abi3 para Python 3.9+ en
     Windows y Linux): tablas, búsquedas por índice, validación de índices y
     lectura en Arrow por la interfaz PyCapsule, que pyarrow, Polars y DuckDB
     leen sin copiar. Lee sin el GIL.
   - *Hecho en la fase 9:* relaciones (ver abajo).
   - *Hecho en la fase 4:* proveedor de tablas para DataFusion (SQL con
     filtros que usan los índices).
   - *Pendiente:* API en C para otros lenguajes.
4. **Servidor LAN.**
   - *Hecho:* HTTP/JSON de solo lectura (`madriguera-servidor`): tokens por
     cliente con permisos por fuente y campos ocultos por tabla, TLS,
     exportación en streaming (JSONL, CSV, Arrow IPC),
     servicio nativo de Windows, registro en archivo, y protocolo PostgreSQL
     con DataFusion (SQL de solo lectura; filtros resueltos con el CDX), búsquedas simples y múltiples,
     paginación, caché de tablas con cierre por inactividad y límite de
     consultas concurrentes. Ver [SERVIDOR.md](SERVIDOR.md).
   - *Hecho en la fase 10:* escritura por SQL (ver abajo).
   - *Pendiente:* validar el protocolo PostgreSQL con DBeaver y Power BI.
5. **Escritura en carpeta de pruebas, sin concurrencia** — *hecha*. Por
   etapas, de menor a mayor riesgo; cada una validada contra VFP 9 real. Lo
   que cada etapa rechazaba lo levantaron las siguientes; lo que queda, en
   [Pendiente](#pendiente).
   - *5a, hecha y validada byte a byte contra VFP 9:* cambio de campos
     que no usa ningún índice y baja/recuperación lógica, desde la librería
     (`Fuente::abrir_escritura`, `Escritor`) y la CLI (`escribible`,
     `cambiar`, `borrar`, `recuperar`; simulación por omisión y auditoría en
     JSONL). Se rechaza antes de escribir: campos de índice o de filtro `FOR`,
     bajas si un filtro usa `DELETED()`, tags que el motor no entiende, tablas
     cuyo DBC tiene triggers de update/delete o reglas, memos, autoincrementales
     y campos `V`/`Q`. Prueba diferencial en `docs/vfp/5a_diferencial.prg`: con
     REPLACE de todos los tipos, NULL, BLANK y DELETE, el DBF y el CDX que deja
     Madriguera son idénticos a los de VFP.
   - *5b, hecha y validada byte a byte contra VFP 9:* memos `M` (texto y
     `NOCPTRANS`) como VFP: vacío deja el puntero a 0, en el sitio si cabe en
     los bloques del memo viejo (solo cabecera y datos; los restos del viejo
     se quedan) y al final del FPT si no (datos, `fsync`,
     siguiente bloque libre, `fsync`, registro). Se rechazan general, blob,
     memos DBT o de puntero ASCII y un FPT con datos más allá del siguiente
     bloque libre. CLI: `--poner CAMPO=texto` y `--poner-archivo CAMPO=ruta`.
     Prueba diferencial en `docs/vfp/5b_diferencial.prg`: con memos más
     cortos, que no caben, nuevos, vaciados, NULL, binarios y con acentos y
     CRLF, el DBF y el FPT que deja Madriguera son idénticos a los de VFP.
   - *5c, cambios de campos indexados:* el CDX se mantiene como VFP 9
     (`cdx/escritura.rs`): borrado de la clave vieja e inserción de la nueva,
     reparto con la hermana por bytes, divisiones, páginas nuevas al final y
     hojas reescritas sobre sí mismas. Reglas deducidas de un experimento con
     VFP (`docs/vfp/5c_experimento.prg`) cuyas 200 copias del CDX se
     reproducen byte a byte salvo la cola de los nodos interiores, donde VFP
     deja restos de memoria (`LECCIONES.md`, 20g). Antes de escribir se
     comprueba que la clave vieja esté en el tag (si no, se rechaza) y que un
     tag candidato no repita claves. Los campos de tags `FOR`, `UNIQUE` o
     descendentes quedaron bloqueados hasta la fase 12. Un segundo experimento
     (`docs/vfp/5c_interiores.prg`, 300 inserciones en tres tags) fijó cómo
     se parten los nodos interiores y el orden de los tags. Prueba
     diferencial en `docs/vfp/5c_diferencial.prg`: 2 bajas y 300 `REPLACE`
     sobre seis tags (carácter candidato, `UPPER()`, numérico, `DTOS()+`,
     fecha-hora y entero); el DBF es idéntico al de VFP y el CDX también,
     salvo la cola de los nodos interiores.
   - *5c, altas:* `Escritor::agregar` y `madriguera agregar`. Los campos que
     no se dan quedan en blanco como en VFP con `SET NULL OFF`; los
     autoincrementales toman el siguiente valor y avanzan el de la cabecera;
     la clave entra en todos los tags (en uno que admite NULL, con su byte de
     marca). Orden: memos, `fsync`, registro y `0x1A`, `fsync`, cabecera
     (autoincrementales, fecha y contador), `fsync`, CDX. Se rechaza si algún
     tag no se mantiene, si el DBC tiene trigger de insert o reglas, si falta
     un campo con valor por omisión en el DBC, si hay campos general, blob,
     `V` o `Q`, o si el archivo no termina donde dice la cabecera.
     Experimento `docs/vfp/5c_altas.prg` (40 altas de seis formas sobre una
     tabla con todos los tipos, NULL, autoincremental, memos y cinco tags) y
     `docs/vfp/5c_altas.py`, que las repite: el DBF, el CDX y el FPT son
     idénticos a los de VFP en los 40 pasos.
6. **Escritura concurrente con FoxPro en vivo** — *hecha*. Bloqueos idénticos a los de VFP
   (`bloqueo.rs`), medidos con VFP real: `docs/vfp/6_bloqueos.prg` y
   `LECCIONES.md`, 20j. Cada escritura toma todos sus bloqueos a la vez (el
   registro, o la cabecera en un alta; el CDX si cambia una clave o es un
   alta; el FPT si escribe un memo), reintentando hasta la espera
   (`--espera-bloqueo`, 3 s por omisión) sin retener ninguno mientras espera.
   Bajo los bloqueos relee el registro (o el contador y los autoincrementales)
   y comprueba que las cabeceras de los tags siguen como al abrir (un
   `REINDEX` las cambia). Cada cambio del CDX incrementa su contador de
   cambios, que VFP mira para tirar sus páginas en caché (20k). En Linux, la
   carpeta de red tiene que estar montada con `cache=none`; si no, el escritor
   no aplica (20m). Probado con VFP escribiendo a la vez durante un minuto
   (`docs/vfp/6_convivencia.prg` y `.py`): ninguna escritura perdida y el
   índice correcto tras cada paso.
7. **Escritura desde Python y desde el servidor** — *hecha*. El mismo
   `Escritor` en `madriguera.abrir_escritura` / `Escritor` (Python) y en
   `POST/PATCH …/registros` (HTTP). A diferencia de la CLI, aplican por
   omisión (`simular` para no escribir). Los valores sueltos (texto de un
   formulario, `float`, `None`/`null`) se adaptan al tipo del campo
   (`Escritor::adaptar`); `None` es NULL o, si el campo no lo admite, en
   blanco. Concurrencia optimista opcional con `si_coincide`
   (`Escritor::coincide`: mismos bytes que escribiría VFP, y luego el
   registro entero se vuelve a comprobar bajo los bloqueos). En el servidor,
   permiso por cliente (`escribir`, solo fuentes en modo escritura), campos
   ocultos que tampoco existen al escribir y auditoría obligatoria con el
   cliente. CLI, Python y servidor comparten el informe y la auditoría
   (`auditoria.rs`).
8. **Integridad referencial del DBC** — *hecha*. `ri.rs` reconoce el código
   que genera el asistente RI de VFP 9 en los procedimientos almacenados
   (`StoredProceduresSource`) regenerándolo con sus plantillas y comparando.
   Con los triggers reconocidos, las tablas padre admiten cambios y `RECALL`, y `borrar` da de baja en cascada los hijos como VFP
   (orden medido con Process Monitor, diferencial byte a byte;
   `LECCIONES.md`, 26). El informe lleva `cascada: [{tabla, recno}]`.
   Pendiente: cascadas anidadas y las variantes restrict.
9. **Relaciones** — *hecha*. `relaciones.rs` junta tres orígenes: los
   objetos `Relation` vivos del DBC, las cascadas del código RI que el DBC
   no tenga y las `[[relacion]]` de la configuración (`fuente.tabla.campo`,
   también entre sistemas). Navega de un registro a sus hijos o a su padre
   con la semántica de `SEEK` de VFP (prefijo en tags compuestos), usando el
   índice si lo hay, y comprueba relaciones contra los datos (hijos sin
   padre). Una relación de producción vale desde su copia de pruebas, leyendo
   las copias (`LECCIONES.md`, 27). En la CLI (`relaciones`, `hijos`,
   `padre`, `validar-relaciones`), Python (`Configuracion.relaciones`,
   `hijos`, `padre`, `validar_relaciones`) y el servidor (`…/relaciones`,
   `…/registros/{n}/hijos` y `/padre`, solo con acceso a los dos extremos y
   sin claves ocultas).
10. **Escritura por SQL** — *hecha*. `INSERT`, `UPDATE` y `DELETE` por el
    protocolo PostgreSQL (`sql/escritura.rs`), con los permisos, campos
    ocultos y auditoría de la API HTTP. Cada sentencia se convierte en un
    `SELECT` que resuelve DataFusion (filas afectadas con el índice o por
    `_recno`, que ahora se lee directamente, y valores nuevos calculados),
    y se aplica fila a fila con el `Escritor`: primero todas simuladas,
    después escritas; un fallo a mitad dice qué quedó escrito. `RETURNING`,
    etiquetas de filas afectadas y sentencias preparadas, como necesitan
    Laravel y psycopg. Sin transacciones en un DBF: lo escrito dentro de
    `BEGIN` queda escrito, y un `ROLLBACK` que tendría que deshacerlo da
    error `25P02` en lugar de fingir.
11. **Cascada de update del RI** — *hecha*. Cambiar la clave de un padre
    (`sc0011.NUM_DOC`, `sc0015.NUM_BOL`, `sc0017.NUM_FAC`) la pasa a sus
    hijos vivos como el trigger del asistente: todo preparado en memoria y
    con todos los bloqueos a la vez, o nada escrito. Diferencial byte a
    byte contra VFP y prueba real en la copia de pruebas
    (`LECCIONES.md`, 29).
12. **Tags descendentes, `FOR` y `UNIQUE`** — *hecha*. Medido con VFP 9
    (`docs/vfp/12_indices.prg`): un tag descendente guarda el árbol
    ascendente y VFP lo lee al revés (el lector lo tenía mal); un `FOR` mete
    y saca la clave según el filtro, también al borrar y recuperar con
    `DELETED()`; un `UNIQUE` nunca pone otro registro en lugar del que se va.
    Los tres se mantienen al escribir (diferencial byte a byte con VFP en
    diez operaciones), y los `FOR` y `UNIQUE` se leen pidiéndolos por su
    nombre, con el orden de VFP (`LECCIONES.md`, 30). Pendiente: `UNIQUE` con
    `FOR` y la baja en cascada con tags `FOR … DELETED()`.

## Pruebas

- Unitarias y de integración con tablas sintéticas generadas en las propias
  pruebas (`crates/madriguera/tests/comun`).
- **Experimentos con Visual FoxPro 9 real** (`docs/vfp/`): cada fase de
  escritura tiene un programa que VFP ejecuta en una carpeta de pruebas de la
  red y una prueba diferencial que repite lo mismo con Madriguera y compara
  byte a byte. El orden de bloqueos y escrituras se mide con Process Monitor.
  Las reglas que salen de ahí quedan en pruebas sintéticas del núcleo.
- **Red probada:** Linux con CIFS contra el servidor de archivos Windows, con
  FoxPro escribiendo a la vez (fase 6). Pendiente el resto de la matriz (ver
  [Pendiente](#pendiente)).
- Las pruebas contra tablas reales se ejecutan aparte, en el servidor donde
  están los datos, contra fuentes de pruebas. Los datos nunca entran al
  repositorio.

## Pendiente

Estado a diciembre de 2026, tras la fase 12. Censo de las copias de pruebas
de Sisclin y Sislab (248 tablas): todas se leen; en todas se puede escribir
salvo `sis_dser`, cuyo tag `NUM_GC` usa un campo que no existe. Lo único
bloqueado en las demás son los campos autoincrementales (95 tablas; VFP
tampoco los deja cambiar salvo con `SET AUTOINCERROR OFF`) y un memo en cada
una de las dos copias sueltas `sc0204a - copia` y `SC0204B - copia`, que no
tienen su FPT. Ninguna tiene campos `G`, `W`, `V`, `Q`, `B`, `Y` ni
`F`, tags `FOR`, `UNIQUE` o descendentes, colación `GENERAL` ni archivos
`.IDX`.

Así que lo que falta para Sisclin y Sislab es sobre todo **decidir y
verificar**, no implementar. Cada punto dice qué hace falta para cerrarlo:
una decisión, un experimento con VFP 9 (como los de `docs/vfp/`), una prueba
con una herramienta real o solo código.

### 1. Decisiones

| Qué | Por qué importa | Para cerrarlo |
|---|---|---|
| Escribir en producción | Abierto con `modo = "produccion"`: lista cerrada de tablas y operaciones, y auditoría obligatoria. Primer uso: las altas y cambios que data-analytics hacía con su propio escritor (devoluciones y bandeja de pagos de Sisclin). | Ampliar tabla a tabla, con la operación probada antes en la copia de pruebas con los mismos `permisos`. |
| Licencia | Necesaria para distribuir o publicar. | Decisión. |
| Publicar en crates.io / PyPI | Los nombres `madriguera` están libres en ambos (diciembre de 2026). | Decisión; depende de la licencia. |
| Instalación del servicio | Hoy: binarios del CI y `madriguera-servidor servicio` en Windows o una unidad de systemd. | Decidir si hace falta un instalador. |

### 2. Verificar lo que ya funciona

| Qué | Estado | Para cerrarlo |
|---|---|---|
| Cascadas RI (baja y cambio de clave) con VFP escribiendo a la vez en el padre o las hijas | Probado con bloqueos simulados; las escrituras simples, con VFP en vivo (fase 6). | Experimento de convivencia como `6_convivencia.prg`, con bajas y cambios de clave en cascada (lección 26). |
| Protocolo PostgreSQL con DBeaver, Power BI y Laravel Eloquent | Probado con psql, PDO, psycopg y pandas. | Probarlo con esas herramientas reales y añadir lo que pidan del catálogo `pg_*`. |
| Cierre de tablas inactivas del servidor frente a VFP (`PACK`, `REINDEX` en exclusiva) | Implementado (lección 25). | Prueba con VFP en la red. |
| Matriz de red | Probado: Linux con CIFS contra el servidor Windows. | Windows contra recurso de Windows, Linux contra Samba y disco local. |
| Las 7 tablas cuyos índices no cuadran del todo con los datos (`PRODEAN`, `sc0012`, `sc0029`, `sc0032`, `sc00f1`, `sc00f5`, `sc1001`) | Parecen índices desactualizados de las copias (registros sin entrada, claves en blanco o de otro registro), no fallos de lectura: el resto de cada tag cuadra. Mientras no se reindexen, la escritura rechaza cambiar los campos indexados de esos registros (no encuentra su clave en el tag). | Abrir las mismas copias en VFP y comprobar que ve lo mismo (`SEEK` de esas claves); después, `REINDEX` en las copias. |
| Montajes CIFS sin `serverino` | Sin aviso (lección 13). | Solo código: detectarlo y avisar. |

### 3. Escritura que hoy se rechaza

Todo se rechaza antes de escribir, con el motivo en `escribible`. Ninguno de
estos casos aparece en Sisclin ni en Sislab.

| Qué | Para cerrarlo |
|---|---|
| Campos general y blob (`G`, `W`) | Experimento VFP. |
| Campos `V` y `Q` (también el orden de bits con NULL, lección 5) | Experimento VFP. |
| Memos de puntero ASCII de 10 dígitos (dBase, FoxPro 2) | Experimento con esos formatos. |
| Dar valor a un autoincremental (`SET AUTOINCERROR OFF`) | Experimento VFP; hoy se bloquea como hace VFP por omisión. |
| Triggers propios y reglas de campo o de tabla del DBC | No se puede ejecutar código FoxPro. Como mucho, reconocer reglas sencillas (`!EMPTY(x)`) y comprobarlas antes de escribir. |
| Trigger de insert del DBC (bloquea altas y `RECALL`) | Igual que el anterior, salvo el del asistente RI (restrict), que se podría reconocer. |
| Valores por omisión del DBC en las altas | Hoy hay que darlos; evaluarlos si son expresiones simples. Solo código y un experimento corto. |
| Integridad referencial restrict, cascadas anidadas (una hija con su propia cascada), cascada de update con claves que no son texto de la misma longitud y codepage, o con NULL antes o después | Experimento VFP por variante (como los de las fases 8 y 11). En Sisclin, las tres cascadas de update son de texto con la misma longitud. |
| Tag `UNIQUE` con filtro `FOR` | Experimento VFP (lección 30). |
| Baja en cascada con tags `FOR … DELETED()` en el padre o las hijas | Experimento VFP (lección 30). |
| Índices `.IDX` sueltos y CDX no estructurales | Si la aplicación los abre con `SET INDEX`, una escritura de Madriguera no los actualiza. Leerlos y mantenerlos (o avisar) necesita un experimento. En las copias solo hay dos CDX sueltos que parecen restos (`sc00f7back.CDX`, `parametros__.CDX`). |

### 4. Lectura

| Qué | Para cerrarlo |
|---|---|
| Colación `GENERAL` (y otras) | Experimento VFP: claves de todos los caracteres de cada codepage. Hoy la validación detecta la diferencia y no se usa ese tag. |
| Nombres largos de campos del DBC | Solo código: leerlos del DBC y ofrecerlos como alias. |
| `.IDX` sueltos y CDX no estructurales | Solo código para leerlos; ver arriba para escribir. |

### 5. Clientes y servidor

| Qué | Para cerrarlo |
|---|---|
| Transacciones en SQL | No se pueden dar sobre un DBF sin deshacer; hoy un `ROLLBACK` tras escribir da error `25P02`. Se queda así salvo que haga falta un diario de deshacer. |
| `UPDATE … FROM`, `DELETE … USING`, `ON CONFLICT` | Solo código, si algún cliente lo necesita. |
| Clave de idempotencia en la API de escritura | Solo código. |
| Avisos de cambios (sondeo de firma de tablas) | Solo código. |
| API en C (cdylib + cabecera) para .NET, Go… | Solo código. |
| Arrow Flight para transferencias masivas | Opcional; hoy hay Arrow IPC por HTTP. |
