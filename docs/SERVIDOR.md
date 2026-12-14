# Servidor HTTP/JSON

`madriguera-servidor` publica las tablas en la red local como una API JSON
(de lectura, y de [escritura](#escritura) en las fuentes de pruebas para los
clientes que lo tengan permitido) y, opcionalmente, por el **protocolo de PostgreSQL** para
consultas SQL (ver [SQL](#sql-protocolo-postgresql)). Sirve a cualquier lenguaje con un cliente HTTP: PHP/Laravel,
.NET, JavaScript, Python sin la librería nativa...

Lo ideal es instalarlo **en el servidor de archivos** (disco local, sin la
latencia de SMB) o en un equipo de la misma red que vea la carpeta compartida.
Los clientes ya no necesitan acceso a la carpeta.

## Puesta en marcha

1. Generar un token por cliente:

   ```bash
   madriguera-servidor token --nombre laravel --fuentes sisclin,sislab
   ```

   Muestra el token (se guarda en el cliente, p. ej. en el `.env` de Laravel)
   y el bloque a pegar en la configuración. El servidor solo guarda el hash
   SHA-256 del token.

2. Añadir la sección `[servidor]` al mismo `madriguera.toml` de las fuentes
   (ver `madriguera.ejemplo.toml`):

   ```toml
   [servidor]
   escuchar = "0.0.0.0:8443"
   tls = { certificado = "servidor.crt", clave = "servidor.key" }

   [[servidor.clientes]]
   nombre = "laravel"
   token_sha256 = "…"
   fuentes = ["sisclin", "sislab"]
   ```

3. Comprobar y arrancar:

   ```bash
   madriguera-servidor -c madriguera.toml comprobar
   ```

   ```bash
   madriguera-servidor -c madriguera.toml
   ```

### Opciones de `[servidor]`

| Opción | Por omisión | |
|---|---|---|
| `escuchar` | `127.0.0.1:8080` | Dirección y puerto. `0.0.0.0` para toda la red. |
| `tls` | — | Certificado y clave en PEM. Sin TLS, datos y tokens viajan en claro. También se usa para SQL. |
| `sql` | — | Dirección del protocolo PostgreSQL, p. ej. `0.0.0.0:5432`. Sin ella no se escucha. |
| `cerrar_inactivas_segundos` | `30` | Cierra los archivos de una tabla tras ese tiempo sin uso. |
| `max_concurrentes` | `16` | Consultas leyendo archivos a la vez; el resto espera. |
| `max_registros` | `10000` | Máximo de registros por respuesta. |
| `max_valores` | `1000` | Máximo de valores en una búsqueda múltiple. |
| `sin_autenticacion` | `false` | Solo se acepta escuchando en `127.0.0.1`. Sin autenticación no se puede escribir. |
| `auditoria` | — | Archivo JSONL (relativo a la configuración) donde se anota cada escritura. Obligatorio si algún cliente tiene `escribir`. |
| `registro` | stderr | Archivo de registro (relativo a la configuración). Se rota a los 10 MiB dejando `<archivo>.1`. Como servicio de Windows, por omisión `madriguera-servidor.log` junto a la configuración. |

## Seguridad

- **Tokens por cliente**, cada uno limitado a sus fuentes (`"*"` para todas).
  Sin clientes configurados, el servidor no arranca salvo en `127.0.0.1` con
  `sin_autenticacion = true`.
- **TLS**: muy recomendable fuera de `127.0.0.1`, porque son datos clínicos. Sirve un
  certificado de la CA interna o uno autofirmado distribuido a los clientes.
  `comprobar` y el arranque avisan si se escucha en la red sin TLS.
- **Escritura por cliente y por tabla**: un cliente escribe únicamente en
  las fuentes de su lista `escribir`, que tienen que estar en
  `modo = "escritura"` (copias de pruebas, con `prueba_de`) o en
  `modo = "produccion"`. En una de producción solo se pueden usar las tablas
  y operaciones de sus `permisos`. El servidor no arranca si no es así. Cada escritura se anota en `auditoria` con el
  cliente. Ver [Escritura](#escritura).
- **Registro**: una línea por petición (en stderr o en el archivo de
  `registro`) con cliente, ruta, código y tiempo. No se registran los parámetros de búsqueda, porque pueden contener
  documentos o nombres.
- Las respuestas no incluyen rutas de archivos del servidor (salvo en
  mensajes de error, pensados para el desarrollador del cliente).
- Restringir el puerto en el cortafuegos a los equipos que lo usan.

### Campos ocultos por cliente

Un cliente puede tener reglas que le ocultan campos de ciertas tablas:

```toml
[[servidor.clientes]]
nombre = "estadisticas"
token_sha256 = "…"
fuentes = ["sisclin"]

[[servidor.clientes.restricciones]]
tabla = "sisclin.pacientes"      # fuente.tabla, sin extensión
ocultar = ["DNI", "TELEFONO", "DIRECCION"]

[[servidor.clientes.restricciones]]
tabla = "sislab.*"               # todas las tablas de la fuente; "*.*" para todas
permitir = ["CODIGO", "FECHA", "RESULTADO"]   # solo estos campos
```

- Cada regla lleva `ocultar` o `permitir`, no los dos. Si varias reglas
  coinciden con una tabla se aplican todas: un campo se ve solo si ninguna lo
  oculta.
- La regla se compara con el nombre real del archivo, sin distinguir
  mayúsculas, así que pedir la tabla con otra capitalización no la esquiva.
- Un campo oculto no aparece en ninguna respuesta: registros, búsquedas,
  información de la tabla. Pedirlo en `campos` o buscar por él da el mismo
  error que un campo inexistente.
- También se ocultan los **tags cuya expresión o filtro usa un campo oculto**
  (por ejemplo `DNI` o `UPPER(APELLIDOS)+DNI`): sus claves contienen el dato.
  No se listan, no se pueden usar con `tag=` y `validar` no los compara.

## Convivencia con FoxPro

- Cada consulta comprueba si la tabla cambió (un `stat`) y, si cambió, la
  vuelve a abrir: los registros que añade FoxPro aparecen en la siguiente
  consulta.
- Las tablas sin uso se cierran a los `cerrar_inactivas_segundos`. En Windows,
  un archivo abierto impide a FoxPro abrirlo en exclusiva (`PACK`, `REINDEX`).
  Para el mantenimiento basta con no hacer consultas durante ese tiempo, o
  detener el servicio.
- Errores `503` con `Retry-After: 1` (`ocupado`, `archivo_cambio`): un bloqueo
  momentáneo de FoxPro o un archivo que cambió durante la lectura. Reintentar.

## API

Todas las rutas salvo `/salud` exigen la cabecera
`Authorization: Bearer <token>`. Las tablas se nombran como en la carpeta, sin
extensión y sin distinguir mayúsculas.

| Ruta | |
|---|---|
| `GET /salud` | Estado y versión. Sin token. |
| `GET /fuentes` | Fuentes visibles para el cliente. |
| `GET /fuentes/{fuente}/tablas` | Nombres de las tablas. |
| `GET /fuentes/{fuente}/tablas/{tabla}` | Campos, número de registros, diagnóstico e índices. |
| `GET …/{tabla}/registros` | Registros por páginas: `desde`, `limite` (100), `sin_borrados`, `campos`. |
| `GET …/{tabla}/registros/{n}` | Un registro por número (`RECNO()`). |
| `GET …/{tabla}/buscar` | Búsqueda (ver abajo). |
| `POST …/{tabla}/buscar` | Varias igualdades en una petición. |
| `GET …/{tabla}/indices` | Tags del CDX. |
| `GET …/{tabla}/validar` | Compara los índices con los datos (lee todo: diagnóstico). |
| `GET …/{tabla}/exportar` | Tabla completa o un tramo en JSONL, CSV o Arrow, en streaming. |
| `GET …/{tabla}/escribible` | Qué se puede escribir en la tabla. Solo con permiso de escritura. |
| `POST …/{tabla}/registros` | Alta. |
| `PATCH …/{tabla}/registros/{n}` | Cambio de campos. |
| `POST …/{tabla}/registros/{n}/borrar` | Baja lógica (`DELETE`). |
| `POST …/{tabla}/registros/{n}/recuperar` | Quita la marca de borrado (`RECALL`). |
| `GET …/{tabla}/relaciones` | Relaciones de la tabla (del DBC, del código RI y declaradas). |
| `GET …/{tabla}/registros/{n}/hijos` | Hijos vivos del registro, por relación: `relacion`, `limite`, `campos`. |
| `GET …/{tabla}/registros/{n}/padre` | Padre vivo del registro; como `hijos`. |

### Registros

```json
{"_recno": 13, "_deleted": false, "NUM_DOC": "0000001003", "IMPORTE": "-12", "FECHA": "2026-01-13"}
```

- `_recno` es el número de registro físico; `_deleted`, el borrado lógico.
  Los borrados se devuelven salvo con `sin_borrados=true`.
- Números N, F e Y como **texto**, para no perder precisión (en PHP, usar
  `bcmath` o `brick/math` si se opera con ellos). Enteros I y dobles B como
  números JSON.
- Fechas `AAAA-MM-DD`; fecha y hora `AAAA-MM-DDTHH:MM:SS.mmm`.
- `null`: NULL o valor en blanco (fecha, número, lógico o memo vacíos).
- Un dato que no se puede interpretar: `{"invalido": motivo, "bruto": hex}`.
- `campos=NUM_DOC,FECHA` limita los campos devueltos.

### Búsqueda

`GET …/buscar` con `campo` **o** `tag` y uno de:

| Parámetros | |
|---|---|
| `valor=0000012345` | Igualdad. |
| `desde=…&hasta=…` | Rango con extremos incluidos; uno puede faltar. |
| `prefijo=GARC` | Textos que empiezan así. |

Más `modo` (`auto`, `indice`, `verificar`, `recorrido`), `sin_borrados`,
`campos` y `limite` (1000 por omisión).

- Con `campo` se usa un tag cuya expresión sea ese campo; con `tag`, la
  expresión del tag (p. ej. `tag=NOMBRE` sobre `UPPER(NOMBRE)`).
- Los textos se comparan como en el índice: **distinguen mayúsculas** y se
  rellenan con espacios. Valores: números con punto, fechas `AAAA-MM-DD`,
  lógicos `T`/`F`.
- Cada registro encontrado por índice se comprueba contra los datos. En modo
  `auto`, si el índice no sirve se recorre la tabla y la respuesta lo dice.

```json
{"via": "indice", "tag": "NUM_DOC", "motivo": null, "total": 4, "truncado": false, "registros": [ … ]}
```

`via` es `indice`, `verificada` o `recorrido` (con el `motivo`). Si `total`
supera `limite`, `truncado` es `true`.

`POST …/buscar` busca varios valores de una vez (por ejemplo, los documentos
de una página de resultados):

```json
{"campo": "NUM_DOC", "valores": ["0000001000", "0000001014"], "campos": ["NOMBRE"], "sin_borrados": true}
```

Responde `{"truncado": false, "resultados": [{"valor", "via", "tag", "motivo", "registros"}, …]}`.
Los códigos y documentos se envían siempre como texto: un número JSON perdería
los ceros a la izquierda y se rechaza.

### Exportar

`GET …/exportar` devuelve la tabla en orden físico, sin el límite de
`max_registros`, a medida que se lee: el servidor no la carga entera en
memoria (unos 12 MB para 218.000 registros).

| Parámetro | |
|---|---|
| `formato` | `jsonl` (por omisión), `csv` o `arrow`. |
| `desde`, `limite` | Primer registro y cuántos; sin `limite`, hasta el final. |
| `sin_borrados`, `campos` | Como en `registros`. |
| `numericos` | Solo Arrow: `decimal` (exacto, por omisión) o `float`. |

- **JSONL** (`application/x-ndjson`): un registro JSON por línea, igual que
  en `registros`.
- **CSV** (`text/csv`, UTF-8, separador coma, fin de línea CRLF): cabecera y
  una fila por registro, con `_recno` y `_deleted` primero. Nulos y datos que
  no se pudieron interpretar quedan vacíos.
- **Arrow IPC** (`application/vnd.apache.arrow.stream`): lo leen pyarrow,
  Polars, DuckDB o pandas. Los tipos son
  los de la librería de Python (`Decimal128`, `Date32`, `Timestamp`…).

Si falla la lectura a mitad (un archivo que cambia, un error de red con la
carpeta compartida), la respuesta se **corta** y el cliente ve una descarga
incompleta, nunca un archivo truncado que parezca bueno. Una exportación
ocupa una de las `max_concurrentes` consultas mientras dura; si el cliente se
desconecta, se detiene.

### Relaciones

Un cliente solo ve una relación si tiene acceso a las fuentes de los dos
extremos y ninguna de las dos claves usa un campo que tenga oculto; las
demás no existen para él (`404 relacion_inexistente` si las pide por
nombre). Los registros devueltos ocultan los mismos campos que en el resto
de rutas.

```bash
curl "$URL/fuentes/ventas/tablas/clientes/registros/12/hijos?relacion=cliente_pedidos" -H "Authorization: Bearer $TOKEN"
```

```json
{"recno": 12, "grupos": [
  {"relacion": {"nombre": "cliente_pedidos", "origen": "declarada",
                "padre": {"fuente": "ventas", "tabla": "clientes", "clave": "ID_CLI", "tag": null},
                "hija": {"fuente": "ventas", "tabla": "pedidos", "clave": "ID_CLI", "tag": null}},
   "tabla": "ventas.pedidos", "clave": "C0012", "via": "indice", "tag": "ID_CLI", "motivo": null,
   "total": 2, "truncado": false, "registros": [{"_recno": 40, "_deleted": false, "ID_CLI": "C0012"}]}]}
```

Sin `relacion`, hay un grupo por cada relación en la que la tabla es padre
(en `hijos`) o hija (en `padre`).

### Escritura

Solo para clientes con la fuente en `escribir`, en fuentes de pruebas o en
fuentes de producción con `permisos`. Estas, además, anotan cada escritura en
su propia `auditoria`, con el cliente:

```toml
[fuentes.sisclin]
ruta = "/mnt/sisclin"

[fuentes.pruebas]
ruta = "/mnt/sistemas/SoporteTi/sisclin"
modo = "escritura"
prueba_de = "sisclin"

[servidor]
auditoria = "madriguera-auditoria.jsonl"

[[servidor.clientes]]
nombre = "laravel"
token_sha256 = "…"
fuentes = ["sisclin", "pruebas"]
escribir = ["pruebas"]
```

Cada petición toma los mismos bloqueos que Visual FoxPro 9, escribe y los
suelta, así que se puede escribir con FoxPro trabajando en la misma tabla.
Mantiene el CDX (también los tags descendentes, `FOR` y `UNIQUE`) y los
memos como VFP. Lo que el motor aún no sabe mantener (triggers propios y
reglas del DBC, tags `UNIQUE` con `FOR`, campos general, blob, `V` y `Q`) se
rechaza con `422 escritura_no_permitida` sin escribir nada. Los
triggers de integridad referencial del asistente de VFP sí se siguen: una
baja da de baja también los registros hijos de las tablas de la misma
fuente, y cambiar la clave la propaga a los hijos vivos; la respuesta los
lista en `cascada`;
`GET …/escribible` dice de antemano qué campos y operaciones se pueden usar.
En Linux, la carpeta tiene que estar montada con `cache=none`
(`docs/LECCIONES.md`, 20m): si no, el servidor rechaza la escritura.

```bash
# Cambio de campos; con si_coincide, solo si el registro sigue teniendo esos valores.
curl -X PATCH "$URL/fuentes/pruebas/tablas/sc0011/registros/12" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"valores": {"TELEFONO": "600123123", "IMPORTE": 12.5}, "si_coincide": {"NUM_DOC": "0000012345"}}'

# Alta: los campos que no se den quedan en blanco, como en VFP.
curl -X POST "$URL/fuentes/pruebas/tablas/sc0011/registros" … -d '{"valores": {"NUM_DOC": "0000099999"}}'

# Baja y recuperación (el cuerpo es opcional).
curl -X POST "$URL/fuentes/pruebas/tablas/sc0011/registros/12/borrar" -H "Authorization: Bearer $TOKEN"
```

Respuesta de un cambio, baja o recuperación (de un alta: `valores` con el
registro entero en lugar de `cambios` y `borrado`):

```json
{"tabla": "pruebas.sc0011", "operacion": "cambiar", "recno": 12, "aplicar": true, "escrito": true,
 "borrado": {"antes": false, "despues": false},
 "cambios": {"TELEFONO": {"antes": "", "despues": "600123123"}}, "cascada": []}
```

- **Se aplica por omisión.** Con `"simular": true` se calcula la respuesta
  sin tocar nada. `escrito` es `false` al simular y cuando el registro ya
  tenía esos valores; solo lo escrito se anota en la auditoría.
- **Valores**: textos, números, `true`/`false` y `null`. `null` es NULL si el
  campo lo admite y, si no, el campo en blanco (como `BLANK`). En campos
  numéricos, fecha y lógicos también vale un texto: `"12.50"`,
  `"2026-03-04"`, `"2026-03-04T10:20:30"`, `"T"`. Un valor que no cabe se
  rechaza (`valor_no_valido`), nunca se recorta ni redondea. Los campos y
  memos binarios no se pueden escribir por HTTP.
- **`si_coincide`** (opcional): `{CAMPO: valor}` que el registro debe tener;
  se compara byte a byte como lo guardaría VFP. Si no coincide, o si otro lo
  cambia mientras se escribe, `409 registro_cambio` y no se escribe nada.
- **Campos ocultos**: no existen tampoco al escribir (pedirlos en `valores` o
  `si_coincide` da el error de un campo inexistente) y no salen en la
  respuesta. Un alta los deja en blanco. La auditoría sí guarda el registro
  entero.
- **Auditoría**: una línea JSON por escritura con la respuesta completa, la
  `fecha` y el `cliente`.
- `503 bloqueado` (con `Retry-After`): FoxPro tuvo bloqueado el registro o el
  índice más de 3 segundos. No se escribió nada: se puede reintentar.

### Errores

```json
{"error": "busqueda_invalida", "mensaje": "búsqueda no válida: número no válido: \"abc\""}
```

| Código HTTP | `error` |
|---|---|
| 400 | `peticion_invalida`, `busqueda_invalida`, `expresion_no_soportada`, `valor_no_valido`, `relacion_invalida` |
| 401 | `no_autenticado` |
| 403 | `sin_permiso`, `sin_permiso_escritura` |
| 404 | `fuente_inexistente`, `no_encontrado`, `registro_inexistente`, `sin_indice`, `tag_inexistente`, `ruta_inexistente`, `relacion_inexistente` |
| 409 | `nombre_ambiguo` (dos archivos que solo difieren en mayúsculas), `registro_cambio` |
| 422 | `escritura_no_permitida` |
| 500 | `indice_invalido`, `indice_inconsistente`, `datos_invalidos`, `auditoria` (se escribió pero no se pudo anotar), `interno` |
| 503 | `ocupado`, `archivo_cambio`, `bloqueado` (con `Retry-After`) |

## Laravel

`config/services.php`:

```php
'madriguera' => [
    'url' => env('MADRIGUERA_URL'),          // https://servidor-archivos:8443
    'token' => env('MADRIGUERA_TOKEN'),
    'ca' => env('MADRIGUERA_CA', true),       // ruta al certificado si es autofirmado
],
```

Un cliente pequeño:

```php
use Illuminate\Http\Client\PendingRequest;
use Illuminate\Support\Facades\Http;

class Madriguera
{
    private function http(): PendingRequest
    {
        return Http::baseUrl(config('services.madriguera.url'))
            ->withToken(config('services.madriguera.token'))
            ->withOptions(['verify' => config('services.madriguera.ca')])
            ->acceptJson()
            ->timeout(30)
            // Bloqueos momentáneos de FoxPro: reintentar.
            ->retry(3, 300, fn ($e) => optional($e->response ?? null)->status() === 503, throw: false);
    }

    public function buscar(string $fuente, string $tabla, array $parametros): array
    {
        return $this->http()
            ->get("/fuentes/{$fuente}/tablas/{$tabla}/buscar", $parametros)
            ->throw()
            ->json();
    }

    public function buscarVarios(string $fuente, string $tabla, string $campo, array $valores, array $campos = []): array
    {
        return $this->http()
            ->post("/fuentes/{$fuente}/tablas/{$tabla}/buscar", array_filter([
                'campo' => $campo,
                'valores' => array_map('strval', $valores),
                'campos' => $campos,
                'sin_borrados' => true,
            ]))
            ->throw()
            ->json('resultados');
    }

    /** Cambia campos de un registro de una fuente de pruebas. */
    public function cambiar(string $fuente, string $tabla, int $recno, array $valores, array $siCoincide = []): array
    {
        // Un 503 (bloqueado) no escribió nada: el reintento es seguro.
        return $this->http()
            ->patch("/fuentes/{$fuente}/tablas/{$tabla}/registros/{$recno}", array_filter([
                'valores' => $valores,
                'si_coincide' => $siCoincide,
            ]))
            ->throw()
            ->json();
    }
}
```

```php
$b = app(Madriguera::class)->buscar('sisclin', 'sc0011', [
    'campo' => 'NUM_DOC',
    'valor' => '0000012345',
    'sin_borrados' => true,
]);
foreach ($b['registros'] as $r) { … }
```

Exportar a un archivo sin cargarlo en memoria (Guzzle escribe la respuesta
directamente con `sink`):

```php
$ruta = storage_path('app/sc0011.csv');
Http::baseUrl(config('services.madriguera.url'))
    ->withToken(config('services.madriguera.token'))
    ->withOptions(['sink' => $ruta])
    ->timeout(600)
    ->get('/fuentes/sisclin/tablas/sc0011/exportar', ['formato' => 'csv'])
    ->throw();
```

En Python, sin la librería nativa:

```python
import pyarrow as pa, requests
r = requests.get(url + "/fuentes/sisclin/tablas/sc0011/exportar",
                 params={"formato": "arrow"}, headers={"Authorization": f"Bearer {token}"},
                 stream=True)
tabla = pa.ipc.open_stream(r.raw).read_all()
```

## SQL (protocolo PostgreSQL)

Con `sql = "0.0.0.0:5432"` en `[servidor]`, cualquier cliente de PostgreSQL
puede consultar las tablas con SQL: psql, DBeaver, Power BI, pandas o la
conexión `pgsql` de Laravel. El motor es DataFusion.

| Conexión | |
|---|---|
| Base de datos | `madriguera` |
| Usuario | el `nombre` del cliente en la configuración |
| Contraseña | su token |
| SSL | obligatorio si el servidor tiene `tls` (`sslmode=require`) |

Cada fuente es un esquema y cada tabla, una tabla:

```sql
SELECT p.num_doc, p.nombre, count(*) AS atenciones, sum(a.importe) AS total
FROM sisclin.sc0011 a
JOIN sisclin.pacientes p ON p.num_doc = a.num_doc
WHERE a.fecha BETWEEN '2026-01-01' AND '2026-01-31'
GROUP BY 1, 2
ORDER BY total DESC
LIMIT 20;
```

- **Nombres en minúsculas** (tablas y columnas), como los identificadores sin
  comillas de PostgreSQL. La primera fuente, por orden alfabético, es el
  esquema por omisión; conviene escribir siempre `fuente.tabla`.
- Columna extra `_recno` (`RECNO()`). Los **registros borrados no aparecen**.
- Tipos: C y M → `text`; N, F, Y → `numeric` exacto; I → `integer`; B →
  `double precision`; D → `date`; T → `timestamp`; L → `boolean`. Los datos
  que no se pueden interpretar llegan como `NULL`.
- Los textos se comparan **distinguiendo mayúsculas**, sin los espacios de
  relleno de la derecha: `nombre = 'ANA'`.
- **Índices**: las condiciones `=`, `IN`, `<`, `<=`, `>`, `>=`, `BETWEEN` y
  `LIKE 'abc%'` sobre un campo que tiene un tag con esa misma expresión se
  resuelven con el CDX en lugar de leer la tabla. El resultado es el mismo
  con o sin índice: DataFusion vuelve a aplicar la condición sobre lo leído.
  Sobre una expresión (`trim(num_doc) = …`, `upper(nombre) = …`) se recorre
  la tabla.
- **`_recno = n`** o **`_recno IN (…)`** leen solo esos registros, sin
  recorrer la tabla.
- **Escritura**: `INSERT`, `UPDATE` y `DELETE` en las fuentes de pruebas
  para los clientes que las tienen en `escribir` (ver abajo). Todo lo demás
  que no sea una consulta (`COPY`, `CREATE`, `TRUNCATE`…) se rechaza con el
  código `25006`.
- Mismos permisos que la API: cada cliente ve solo sus fuentes, y los campos
  ocultos no existen para él. Cada tabla leída cuenta para
  `max_concurrentes`.
- Los `SET` habituales al conectar (`names`, `time zone`, `search_path`,
  `application_name`…) se aceptan; `search_path` no cambia el esquema por
  omisión.

**psql:**

```bash
psql "host=servidor port=5432 dbname=madriguera user=laravel sslmode=require"
```

**Laravel**, en `config/database.php`:

```php
'madriguera' => [
    'driver' => 'pgsql',
    'host' => env('MADRIGUERA_HOST'),
    'port' => env('MADRIGUERA_SQL_PORT', 5432),
    'database' => 'madriguera',
    'username' => env('MADRIGUERA_CLIENTE', 'laravel'),
    'password' => env('MADRIGUERA_TOKEN'),
    'charset' => 'utf8',
    'prefix' => '',
    'sslmode' => 'require',
],
```

```php
$filas = DB::connection('madriguera')
    ->table('sisclin.sc0011')
    ->whereIn('num_doc', $documentos)
    ->where('fecha', '>=', '2026-01-01')
    ->get();
```

No usar `Schema` ni migraciones. Para escribir, ver la sección siguiente.

**pandas:**

```python
import pandas as pd, sqlalchemy as sa
motor = sa.create_engine("postgresql+psycopg://laravel:TOKEN@servidor:5432/madriguera?sslmode=require")
df = pd.read_sql("select * from sisclin.sc0011 where fecha >= '2026-01-01'", motor)
```

Probado con psql, PDO `pgsql` (las sentencias que envía Laravel al conectar y
consultas preparadas), psycopg y pandas con SQLAlchemy. Las herramientas que
leen el catálogo ven fuentes, tablas y columnas mediante una emulación parcial
de `pg_catalog`; DBeaver y Power BI aún no se han probado, y algunas vistas de
administración (`pg_stat_*`) no existen.

### Escritura por SQL

Un cliente con la fuente en `escribir` (solo fuentes con `modo = "escritura"`)
puede usar `INSERT`, `UPDATE` y `DELETE` sobre sus tablas. Se escribe con el
mismo motor que la API HTTP: bloqueos de VFP 9, índices CDX mantenidos,
integridad referencial del DBC (un `DELETE` da de baja en cascada los
hijos y un `UPDATE` de la clave la propaga), campos ocultos que no existen y una línea de auditoría por registro
con el cliente y la sentencia (`"sql"`).

```sql
INSERT INTO pruebas.sc0011 (num_doc, fec_doc, nom_pac) VALUES ('0000300001', '2026-12-01', 'PRUEBA') RETURNING _recno;
UPDATE pruebas.sc0011 SET obs_doc = upper(obs_doc) WHERE num_doc = '0000300001';
DELETE FROM pruebas.sc0011 WHERE _recno = 412345;
```

- Las filas que cambian se buscan como en una consulta (con el índice o por
  `_recno` si se puede). Las expresiones (`importe = importe * 1.18`) las
  calcula DataFusion y el valor se adapta al tipo del campo como en la API.
- **Sin transacciones**: primero se comprueban todas las filas de la
  sentencia (si una no se puede escribir, no se escribe ninguna) y después
  se escriben una a una. Si una escritura falla a mitad (un bloqueo de VFP
  que no se suelta), el error dice qué registros quedaron escritos.
- Como mucho `max_registros` filas por sentencia (código `54000`).
- `RETURNING` devuelve los registros como quedaron (en un `DELETE`, como
  estaban). Las respuestas llevan la etiqueta de PostgreSQL (`INSERT 0 n`,
  `UPDATE n`, `DELETE n`); un `UPDATE` cuenta las filas que cumplen el
  `WHERE` aunque no cambien.
- **`BEGIN … COMMIT`** funciona, pero lo escrito queda escrito al momento.
  Un `ROLLBACK` (o `ROLLBACK TO SAVEPOINT`) que tendría que deshacer algo
  da error `25P02` con cuántas filas quedaron escritas, y la transacción
  queda abortada: otro `ROLLBACK` la cierra. Sin escrituras, `ROLLBACK`
  funciona como siempre.
- Se rechazan `UPDATE … FROM`, `DELETE … USING`, `ON CONFLICT`, escribir
  `_recno`, `TRUNCATE` y `MERGE`. Un `UPDATE` o `DELETE` sin `WHERE` se
  admite dentro del límite de filas.

| SQLSTATE | |
|---|---|
| `42501` | El cliente no puede escribir en esa fuente. |
| `42703` | La columna no existe (o está oculta para el cliente). |
| `22023` | Un valor no vale para el campo (la fila se dice en el mensaje). |
| `0A000` | Sentencia no admitida, o la tabla no se puede escribir (triggers, tags que el motor no mantiene…). |
| `55P03` | Bloqueado por VFP más allá de la espera, o la tabla cambió. |
| `54000` | Más filas que `max_registros`. |
| `25P02` | `ROLLBACK` de algo ya escrito. |

**Laravel** (Eloquent): un modelo sobre una tabla de una fuente de pruebas,
con `_recno` como clave:

```php
class Atencion extends Model
{
    protected $connection = 'madriguera';
    protected $table = 'pruebas.sc0011';
    protected $primaryKey = '_recno';
    public $timestamps = false;
}

$a = Atencion::where('num_doc', '0000300001')->first();
$a->obs_doc = 'REVISADO';
$a->save();   // UPDATE … WHERE _recno = ?
```

`create()` usa `INSERT … RETURNING _recno` y recibe el número de registro.
No usar `DB::transaction` contando con que un fallo deshaga lo escrito.
Probado con el protocolo (sentencias simples y preparadas, como PDO); falta
probarlo con una aplicación Laravel real.

El protocolo PostgreSQL hace el binario mucho más grande (unos 150 MB) y la
compilación mucho más lenta. Para un servidor solo HTTP:
`cargo build --release -p madriguera-servidor --no-default-features`.

## Instalación en Windows

El binario `madriguera-servidor.exe` no necesita nada más. Como servicio
nativo, desde una consola **como administrador**:

```bat
madriguera-servidor.exe -c C:\madriguera\madriguera.toml comprobar
madriguera-servidor.exe -c C:\madriguera\madriguera.toml servicio instalar
sc start Madriguera
```

- Arranca con el equipo, después del cliente de red de Windows
  (`LanmanWorkstation`), y se reinicia solo si falla (a los 10 s, 30 s y
  60 s): por ejemplo, si al arrancar la carpeta compartida aún no responde.
- Guarda la ruta absoluta de la configuración; el `.exe` debe quedarse donde
  estaba al instalarlo. Si se mueve, desinstalar e instalar de nuevo.
- Sin `registro` en la configuración, escribe en
  `madriguera-servidor.log` junto a ella. Los errores de arranque (una
  configuración mal escrita) también van ahí.
- Al detenerlo (`sc stop Madriguera` o desde `services.msc`) termina las
  peticiones en curso, con un máximo de 10 s.
- `servicio desinstalar` lo detiene y lo elimina. Con `--nombre` se pueden
  tener varios (por ejemplo, uno por configuración).

**Cuenta del servicio.** Se instala con `LocalSystem`, que basta si los datos
están en un disco del propio equipo. Para una carpeta compartida de **otro**
equipo:

- Las unidades mapeadas (`Z:`) no existen para un servicio: usar rutas UNC
  (`\\servidor\datos\sisclin`) en `madriguera.toml`.
- `LocalSystem` entra en la red como la cuenta del equipo (`DOMINIO\EQUIPO$`),
  que normalmente no tiene permisos en la carpeta. Lo habitual es una cuenta
  de servicio con permiso de lectura: en `services.msc` → Madriguera →
  Propiedades → Iniciar sesión → «Esta cuenta», o
  `sc config Madriguera obj= DOMINIO\cuenta password= …`.

Sin el servicio, también sirve el Programador de tareas («Al iniciar el
sistema», con el mismo comando y `servir`).

## Instalación en Linux

Una unidad de systemd, `/etc/systemd/system/madriguera.service`:

```ini
[Unit]
Description=Madriguera (servidor HTTP/JSON)
After=network-online.target remote-fs.target
Wants=network-online.target

[Service]
User=madriguera
ExecStart=/usr/local/bin/madriguera-servidor -c /etc/madriguera/madriguera.toml
Restart=on-failure
RestartSec=10

[Install]
WantedBy=multi-user.target
```

`remote-fs.target` espera a los montajes CIFS de `/etc/fstab`. Sin
`registro`, los mensajes van al diario (`journalctl -u madriguera`). Detener
el servicio envía la señal de cierre y termina las peticiones en curso.

## Pendiente

- Probar el protocolo PostgreSQL con Laravel (Eloquent), DBeaver y Power BI
  reales; las pruebas usan psql, PDO, psycopg y pandas con sentencias simples
  y preparadas.
- Clave de idempotencia en `POST`/`PATCH` (hoy un reintento tras un corte de
  red puede repetir un alta).

El resto de lo pendiente del proyecto está en
[DISENO.md](DISENO.md#pendiente).
