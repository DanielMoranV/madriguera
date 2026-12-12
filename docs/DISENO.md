# Diseño de Madriguera

## Objetivo

Un motor que lea y, más adelante, escriba tablas Visual FoxPro (DBF, memos FPT,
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
5. **Escribir es la última fase**, con las mayores garantías.

## Arquitectura

```text
es         E/S por posición, firma de archivos, nombres sin distinguir mayúsculas
codepage   decodificación de textos según la marca de la cabecera
dbf        cabecera, campos, valores, registros, recorridos
memo       FPT y DBT
fuentes    varias carpetas o DBC con nombre, validación pruebas/producción
expr       parser y evaluador de expresiones VFP (claves de índice, filtros)
cdx        búsqueda exacta, por prefijo y por rango
dbc        lectura mínima: objetos y propiedades (triggers, reglas)
escritura  altas, cambios de campos y memos, baja y recuperación (fases 5a–5c)
cdx        mantenimiento al cambiar claves y en altas (fase 5c)
bloqueo    bytes de bloqueo de VFP 9: OFD en Linux, LockFileEx en Windows (fase 6)
---------- pendientes ----------
colacion   GENERAL y otras
cdx        tags FOR, UNIQUE y descendentes
dbc        nombres largos y relaciones del contenedor
```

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

- `modo = "escritura"` exige `prueba_de`: solo se escribe en copias de pruebas.
- Una fuente de pruebas no puede resolver a la misma carpeta que su producción.
- Las relaciones vendrán del DBC si existe, o de un archivo declarado por
  fuente (`relaciones`) para tablas libres. Las relaciones entre fuentes se
  declaran aparte.

## Comunicación con el exterior

Los archivos están en disco local o en la red local, así que algún proceso del
motor corre dentro de esa red. Lo que viaja a los clientes son resultados, no
archivos.

| Forma | Para qué | Estado |
|---|---|---|
| Librería Rust | Núcleo | **fase 1** |
| CLI `madriguera` | Diagnóstico, exportación, scripts | **fases 1–2** (`inspeccionar`, `volcar`, `fuentes`, `indices`, `buscar`, `validar-indice`) |
| Librería Python (PyO3, wheels Windows/Linux) | ETL, FastAPI; resultados en Arrow | **fase 3** (`crates/madriguera-py`) |
| API en C (cdylib + header) | .NET, Go, otros lenguajes | pendiente |
| Servidor LAN: protocolo PostgreSQL | SQL de lectura desde psql, DBeaver, Power BI, psycopg | **fase 4** (`sql` en `[servidor]`) |
| Servidor LAN: HTTP/JSON | Búsquedas puntuales, estado, salud; más adelante, escritura | **fase 4** (`madriguera-servidor`, ver [SERVIDOR.md](SERVIDOR.md)) |
| Servidor LAN: Arrow Flight | Transferencias masivas | opcional |

**Escritura remota.** No por SQL libre, sino con una API explícita: localización
por clave de negocio, `dry_run` por omisión, clave de idempotencia, auditoría
(valor anterior y nuevo) y permisos por fuente y por campo.

**Avisos de cambios.** inotify no funciona sobre CIFS, así que el método general
es sondear la firma de cada tabla y emitir los registros nuevos o cambiados. En
Windows se puede añadir la notificación nativa de cambios.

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
2. **Índices CDX en lectura** — *hecha, pendiente de validar con datos reales*.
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
   - *Pendiente:* proveedor de tablas para DataFusion (SQL con filtros que
     usen los índices).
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
5. **Escritura en carpeta de pruebas, sin concurrencia.** Por etapas, de menor a
   mayor riesgo; cada una validada contra VFP 9 real.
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
     tag candidato no repita claves. Siguen bloqueados los campos de tags
     `FOR`, `UNIQUE` o descendentes. Un segundo experimento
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
6. **Escritura concurrente con FoxPro en vivo.** Bloqueos idénticos a los de VFP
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
- **Pendiente:** corpus de referencia generado por Visual FoxPro 9 real (una
  máquina virtual Windows) y pruebas diferenciales: cada operación del motor
  se compara byte a byte con lo que produce VFP. Imprescindible antes de
  escribir.
- **Pendiente:** matriz de red: Windows contra recurso de Windows, Linux con
  CIFS contra Windows, Linux contra Samba, y acceso local; más una prueba con
  FoxPro añadiendo registros mientras el motor lee.
- Las pruebas contra tablas reales se ejecutan aparte, en el servidor donde
  están los datos, contra fuentes de pruebas. Los datos nunca entran al
  repositorio.

## Decisiones pendientes

- Licencia del proyecto.
- Si se publica en crates.io / PyPI (los nombres `madriguera` están libres en
  ambos a diciembre de 2026).
