# Madriguera

Motor en Rust para leer y manipular tablas **Visual FoxPro** —DBF, memos FPT,
índices CDX y contenedores DBC— de forma rápida y fiel al formato, en Windows o
Linux, con los archivos en disco local o en una carpeta compartida de la red.

No ejecuta código FoxPro ni es un framework web: es la capa de almacenamiento,
pensada para convivir con un sistema FoxPro que sigue en producción.

## Estado

**Fases 1 a 12 hechas.** Lee cualquier tabla de Sisclin y Sislab y escribe en
sus copias de pruebas como Visual FoxPro 9: archivos idénticos byte a byte a
los de VFP (comprobado contra VFP real en cada fase), con sus bloqueos para
convivir con FoxPro en vivo, índices CDX mantenidos (también descendentes,
`FOR` y `UNIQUE`) e integridad referencial del DBC en cascada. Desde la CLI,
Python, la API HTTP y SQL por el protocolo PostgreSQL. En las 248 tablas de
pruebas, solo los autoincrementales (que VFP tampoco deja cambiar) y una tabla
con un tag roto quedan fuera. **En producción solo escribe lo que se declara**:
una fuente con `modo = "produccion"` lista cada tabla con sus operaciones
permitidas y anota cada escritura en su auditoría. Lo que falta está en
[docs/DISENO.md](docs/DISENO.md#pendiente). En Linux, la carpeta de red tiene
que estar montada con `cache=none`.

| | |
|---|---|
| DBF (VFP, FoxPro 2, dBase III) | lectura |
| Tipos | `C N F I B Y D T L M G W V Q` y `_NullFlags` |
| Memos | FPT y DBT |
| Codepages | marca de cabecera o por omisión de la fuente (cp1252, cp850, cp437…) |
| Fuentes múltiples | `fuente.tabla`, con separación pruebas/producción |
| CDX | tags (también descendentes, `FOR`, `UNIQUE` y con NULL), búsqueda exacta, por prefijo y por rango, verificada contra los datos |
| CLI | `inspeccionar`, `volcar` (JSONL/CSV), `fuentes`, `indices`, `buscar`, `validar-indice`, `relaciones`, `hijos`, `padre`, `validar-relaciones` |
| Python | `import madriguera`: tablas, búsquedas, Arrow para pyarrow/Polars/DuckDB/pandas; escritura con `abrir_escritura` |
| Servidor | `madriguera-servidor`: API JSON con tokens, escritura por cliente en fuentes de pruebas, TLS y campos ocultos por cliente; exportación en JSONL, CSV y Arrow; servicio de Windows — ver [docs/SERVIDOR.md](docs/SERVIDOR.md) |
| SQL | protocolo PostgreSQL (DataFusion) en el servidor: probado con psql, Laravel `pgsql`, psycopg y pandas (DBeaver y Power BI, sin probar); filtros por índice; `INSERT`/`UPDATE`/`DELETE` en fuentes de pruebas, sin transacciones |
| Escritura (fases 5 a 12) | solo en fuentes de pruebas, con los bloqueos de VFP: altas, cambio de campos (también indexados, manteniendo el CDX) y de memos `M`, baja y recuperación lógica; auditoría; desde la CLI (simula por omisión), Python, HTTP y SQL. Se rechazan los campos general, blob, `V` y `Q` (ninguna tabla de Sisclin ni Sislab los tiene) — ver [docs/DISENO.md](docs/DISENO.md) |
| DBC | lectura de triggers y reglas para proteger la escritura; integridad referencial del asistente de VFP en cascada al borrar y al cambiar la clave (restrict y cascadas anidadas, pendientes); nombres largos de campos, pendientes |
| Relaciones | del DBC, del código RI y declaradas en la configuración (también entre sistemas): `relaciones`, `hijos`, `padre`, `validar-relaciones`; en Python y en el servidor |

Las decisiones de diseño salen de un sistema real en producción; están en
[docs/LECCIONES.md](docs/LECCIONES.md).

## Uso

### Línea de comandos

```bash
cargo build --release
```

```bash
./target/release/madriguera inspeccionar /ruta/a/clientes.dbf
```

```bash
./target/release/madriguera volcar /ruta/a/clientes.dbf --formato csv --sin-borrados
```

Con varias fuentes, copiar `madriguera.ejemplo.toml` como `madriguera.toml`:

```bash
./target/release/madriguera fuentes --tablas
```

```bash
./target/release/madriguera volcar ventas.clientes --limite 10
```

`volcar` en JSONL añade `_recno` (número de registro físico) y `_deleted`.

### Índices

```bash
./target/release/madriguera indices /ruta/a/clientes.dbf
```

```bash
./target/release/madriguera buscar /ruta/a/clientes.dbf num_doc 0000012345
```

```bash
./target/release/madriguera buscar /ruta/a/clientes.dbf nombre GARC --tag --prefijo
```

```bash
./target/release/madriguera buscar /ruta/a/facturas.dbf fecha 2026-01-01 --hasta 2026-01-31
```

```bash
./target/release/madriguera validar-indice /ruta/a/clientes.dbf
```

`buscar` usa el índice si hay un tag para ese campo (o el tag indicado con
`--tag`) y comprueba cada registro encontrado. Un tag con `FOR` o `UNIQUE`
solo se usa pedido con `--tag`, y da lo que VFP recorrería con `SET ORDER TO`
ese tag: los registros que cumplen el filtro, o una entrada por clave; si el índice no sirve, recorre
la tabla. En stderr indica cómo se resolvió y cuánto tardó. `--modo verificar`
hace las dos cosas y falla si no coinciden. Los textos se comparan como en el
índice: distinguen mayúsculas y se rellenan con espacios.

`validar-indice` compara cada entrada de cada tag con los datos. Es la forma de
comprobar que Madriguera interpreta bien los índices de una instalación
concreta antes de confiar en ellos.

### Relaciones

Madriguera junta las relaciones de tres sitios: los objetos `Relation` del
DBC de la fuente, las cascadas del código de integridad referencial que dejó
el asistente de VFP en los procedimientos almacenados, y las que se declaran
en la configuración, que pueden unir dos fuentes:

```toml
[[relacion]]
nombre = "cliente_pedidos"
padre = "ventas.clientes.ID_CLI"      # fuente.tabla.campo
hija = "ventas.pedidos.ID_CLI"
```

```bash
./target/release/madriguera relaciones ventas
```

```bash
./target/release/madriguera hijos ventas.clientes --recno 12
```

```bash
./target/release/madriguera padre ventas.pedidos --recno 345 --relacion cliente_pedidos
```

```bash
./target/release/madriguera validar-relaciones ventas
```

La clave puede ser también una expresión de VFP sobre los campos, para
claves que un sistema guarda de otra forma:
`hija = 'clin.guias.PADL(ALLTRIM(NUM_LAB),10,"0")'` (sin tag, esa tabla se
recorre).

`hijos` y `padre` buscan como `SEEK` en VFP, con el índice si lo hay, y solo
devuelven registros vivos. En un tag compuesto de la hija (`NUM+COD`), la
clave del padre se busca como prefijo. `validar-relaciones` cuenta los hijos
cuya clave no tiene padre. Una relación declarada sobre la fuente de
producción vale también desde su copia de pruebas, y entonces lee las copias
de pruebas de los dos lados.

### Escritura

En fuentes con `modo = "escritura"` y `prueba_de` (copias de pruebas) o con
`modo = "produccion"`. Una fuente de producción tiene que declarar `permisos`
(cada tabla con sus operaciones: `agregar`, `cambiar`, `borrar`,
`recuperar`) y `auditoria`. Todo lo demás se rechaza antes de escribir,
también las cascadas del RI hacia tablas sin permiso. Cada escritura se anota
en la auditoría de la fuente, se pida o no. Ver `madriguera.ejemplo.toml`.
Primero, qué se puede escribir en una tabla:

```bash
./target/release/madriguera escribible ventas_prueba.clientes
```

Sin `--aplicar` solo se muestra el antes y el después:

```bash
./target/release/madriguera cambiar ventas_prueba.clientes --donde NUM_DOC=0000012345 --poner TELEFONO=999888777
```

```bash
./target/release/madriguera cambiar ventas_prueba.clientes --recno 42 --poner TELEFONO=999888777 --aplicar
```

Un memo largo o con saltos de línea, desde un archivo UTF-8 (en un memo
binario, los bytes tal cual):

```bash
./target/release/madriguera cambiar ventas_prueba.clientes --recno 42 --poner-archivo OBSERVACION=nota.txt --aplicar
```

```bash
./target/release/madriguera borrar ventas_prueba.clientes --recno 42 --aplicar
```

Un alta (`INSERT`): los campos que no se dan quedan en blanco, no NULL, y los
autoincrementales toman el siguiente valor. Sin `--poner`, un registro en
blanco (`APPEND BLANK`):

```bash
./target/release/madriguera agregar ventas_prueba.clientes --poner NUM_DOC=0000099999 --poner NOMBRE=ANA --aplicar
```

`--donde` debe identificar exactamente un registro. `CAMPO=` deja el campo en
blanco (en un memo, sin memo) y `CAMPO=NULL` lo pone a NULL. Cada escritura se
añade a `madriguera-auditoria.jsonl` junto al archivo de configuración. Se
rechazan, sin escribir nada, los campos de tags `UNIQUE` con filtro `FOR`
(los descendentes, los `FOR` y los `UNIQUE` se mantienen como VFP), los
campos general y blob, y las tablas cuyo DBC tiene triggers
o reglas que VFP ejecutaría. Los triggers de integridad referencial del
asistente de VFP sí se siguen, como VFP: cambiar la clave la propaga a los
hijos vivos, y una baja da de baja también los hijos (`cascada` en el
informe). Los memos se escriben como VFP: en el sitio si
caben en sus bloques, al final del FPT si no. Al cambiar un campo indexado se
actualiza el CDX como lo haría VFP; si la clave actual del registro no está en
el índice (índice desactualizado), o un tag candidato quedaría con claves
repetidas, no se escribe nada. Antes de escribir se toman los mismos bloqueos
que tomaría VFP (registro, cabecera, índice, memo); si FoxPro los tiene más de
`--espera-bloqueo` segundos (3 por omisión), no se escribe nada. Un alta entra
en todos los tags (en un `FOR`, si cumple el filtro; en un `UNIQUE`, si nadie
tiene ya la clave), así que la bloquea un tag que el motor no mantenga, igual
que un trigger de insert o una regla del DBC; un campo con valor por omisión en el DBC hay que
darlo.

### Como librería

```rust
use madriguera::{Configuracion, Tabla, Valor};

let tabla = Tabla::abrir("/datos/clientes.dbf")?;
println!("{} registros", tabla.len());
for registro in tabla.recorrer().sin_borrados() {
    let registro = registro?;
    if let Some(Valor::Texto(nombre)) = registro.valor("NOMBRE") {
        println!("{} {nombre}", registro.numero);
    }
}

let cfg = Configuracion::cargar("madriguera.toml")?;
let otra = cfg.abrir("ventas.facturas")?;

// Búsqueda por índice, con recorrido completo si el índice no sirve.
use madriguera::{Criterio, ModoBusqueda, Sobre};
let b = tabla.buscar(
    Sobre::Campo("NUM_DOC"),
    &Criterio::Igual(Valor::Texto("0000012345".into())),
    ModoBusqueda::Auto,
)?;
println!("{} registros por {:?}", b.registros.len(), b.via);
```

### Desde otros lenguajes (Laravel, .NET…)

`madriguera-servidor` publica las tablas como API JSON en la red local:

```bash
madriguera-servidor token --nombre laravel --fuentes sisclin
```

```bash
madriguera-servidor -c madriguera.toml
```

```php
$b = Http::withToken(env('MADRIGUERA_TOKEN'))
    ->get('https://servidor:8443/fuentes/sisclin/tablas/sc0011/buscar', [
        'campo' => 'NUM_DOC', 'valor' => '0000012345',
    ])->throw()->json();
```

Configuración, seguridad, rutas y un cliente completo para Laravel en
[docs/SERVIDOR.md](docs/SERVIDOR.md). El CI deja los binarios compilados de
Windows y Linux como artefactos de cada ejecución.

### Desde Python

La librería se compila como rueda (Python 3.9 o superior, Windows o Linux).
Con Rust instalado:

```bash
pip install maturin
```

```bash
maturin build --release -m crates/madriguera-py/Cargo.toml -o dist
```

```bash
pip install --find-links dist madriguera
```

El CI también deja las ruedas de Windows y Linux como artefactos de cada
ejecución.

```python
from datetime import date
import madriguera

with madriguera.abrir("/datos/clientes.dbf") as t:
    print(len(t), t.campos)

    # Búsqueda por índice (o recorrido si no hay tag para el campo).
    b = t.buscar("NUM_DOC", "0000012345")
    print(b.via, b.numeros, b.registros)

    # Rangos y prefijos; con tag=True se busca sobre la expresión del tag.
    t.buscar("FECHA", desde=date(2026, 1, 1), hasta=date(2026, 1, 31))
    t.buscar("NOMBRE", "GARC", tag=True, prefijo=True)

    # Varias claves a la vez: con índice consulta cada una; sin índice
    # recorre la tabla una sola vez.
    t.buscar("ID_HC", valores=[1201, 1202, 1350])

    # Tabla completa en Arrow: pyarrow, Polars o DuckDB, sin copias.
    tabla = t.arrow(sin_borrados=True).pyarrow()
    df = t.arrow(columnas=["NUM_DOC", "FECHA"]).pandas()

# Con fuentes configuradas:
cfg = madriguera.Configuracion("madriguera.toml")
facturas = cfg.abrir("sisclin.facturas")

# Escritura en fuentes de pruebas (modo = "escritura" y prueba_de) o de
# producción (modo = "produccion", solo lo que diga permisos):
with cfg.abrir_escritura("pruebas.clientes", auditoria="auditoria.jsonl") as e:
    print(e.escribible())  # qué campos y operaciones se pueden usar
    r = e.cambiar(12, {"TELEFONO": "600123123", "SALDO": Decimal("10.50")},
                  si_coincide={"CODIGO": "C0012"})
    print(r["cambios"])    # {"TELEFONO": {"antes": "", "despues": "600123123"}, ...}
    e.agregar({"CODIGO": "C9999", "ALTA": date.today()})
    e.borrar(13)
    e.recuperar(13, simular=True)  # calcula el resultado sin escribir
```

Detalles:

- Los registros son diccionarios con `_recno`, `_deleted` y los campos. NULL
  y los valores en blanco (fecha, número, lógico, memo) son `None`; un dato
  que no se puede interpretar es un objeto `Invalido` con los bytes
  originales.
- Los números N, F e Y son `Decimal` (en Arrow, `decimal128` exacto;
  `numericos="float"` para `float64`). Las fechas son `date` y `datetime`.
- `arrow()` es mucho más rápido que `leer()` para tablas grandes: en una tabla
  sintética de 218.318 registros, 0,14 s frente a 0,47 s en disco local.
- La lectura no retiene el GIL: otros hilos siguen trabajando mientras se
  espera a la red.
- Las excepciones derivan de `madriguera.MadrigueraError`; `Ocupado` y
  `ArchivoCambio` indican que hay que reintentar. Un archivo inexistente es
  `FileNotFoundError`.
- Escritura: se aplica salvo con `simular=True`. `None` es NULL si el campo
  lo admite y, si no, el campo en blanco; en campos numéricos, fecha y
  lógicos también vale un texto (`"12.50"`, `"2026-03-04"`, `"T"`). Lo que
  no cabe o no se puede mantener se rechaza sin escribir nada
  (`ValorNoValido`, `EscrituraNoPermitida`); `si_coincide` que no coincide es
  `RegistroCambio`, y un bloqueo de FoxPro de más de `espera_bloqueo`
  segundos, `Bloqueado` (reintentar).
- **Cerrar las tablas** (`with` o `cerrar()`) en procesos de larga duración:
  en Windows, un archivo abierto impide a FoxPro usarlo en exclusiva (`PACK`,
  `REINDEX`).

## Desarrollo

```bash
cargo test
```

```bash
cargo clippy --all-targets -- -D warnings
```

El CI ejecuta formato, clippy y pruebas en Linux y Windows.

**Las pruebas usan solo tablas sintéticas.** Nunca se suben tablas reales al
repositorio: `.gitignore` excluye `.dbf`, `.cdx`, `.fpt`, `.dbc` y sus
variantes.

Pruebas de Python (con un entorno virtual activo):

```bash
pip install maturin pytest pyarrow
```

```bash
cd crates/madriguera-py && maturin develop && pytest
```
