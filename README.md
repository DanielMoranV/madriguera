# Madriguera

Motor en Rust para leer y manipular tablas **Visual FoxPro** —DBF, memos FPT,
índices CDX y contenedores DBC— de forma rápida y fiel al formato, en Windows o
Linux, con los archivos en disco local o en una carpeta compartida de la red.

No ejecuta código FoxPro ni es un framework web: es la capa de almacenamiento,
pensada para convivir con un sistema FoxPro que sigue en producción.

## Estado

**Fase 2: índices CDX en lectura.**

| | |
|---|---|
| DBF (VFP, FoxPro 2, dBase III) | lectura |
| Tipos | `C N F I B Y D T L M G W V Q` y `_NullFlags` |
| Memos | FPT y DBT |
| Codepages | marca de cabecera o por omisión de la fuente (cp1252, cp850, cp437…) |
| Fuentes múltiples | `fuente.tabla`, con separación pruebas/producción |
| CDX | tags, búsqueda exacta, por prefijo y por rango, verificada contra los datos |
| CLI | `inspeccionar`, `volcar` (JSONL/CSV), `fuentes`, `indices`, `buscar`, `validar-indice` |
| DBC, SQL, Python, servidor | pendientes — ver [docs/DISENO.md](docs/DISENO.md) |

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
`--tag`) y comprueba cada registro encontrado; si el índice no sirve, recorre
la tabla. En stderr indica cómo se resolvió y cuánto tardó. `--modo verificar`
hace las dos cosas y falla si no coinciden. Los textos se comparan como en el
índice: distinguen mayúsculas y se rellenan con espacios.

`validar-indice` compara cada entrada de cada tag con los datos. Es la forma de
comprobar que Madriguera interpreta bien los índices de una instalación
concreta antes de confiar en ellos.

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
