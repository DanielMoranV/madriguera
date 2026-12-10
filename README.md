# Madriguera

Motor en Rust para leer y manipular tablas **Visual FoxPro** —DBF, memos FPT,
índices CDX y contenedores DBC— de forma rápida y fiel al formato, en Windows o
Linux, con los archivos en disco local o en una carpeta compartida de la red.

No ejecuta código FoxPro ni es un framework web: es la capa de almacenamiento,
pensada para convivir con un sistema FoxPro que sigue en producción.

## Estado

**Fase 1: lectura de tablas.**

| | |
|---|---|
| DBF (VFP, FoxPro 2, dBase III) | lectura |
| Tipos | `C N F I B Y D T L M G W V Q` y `_NullFlags` |
| Memos | FPT y DBT |
| Codepages | marca de cabecera o por omisión de la fuente (cp1252, cp850, cp437…) |
| Fuentes múltiples | `fuente.tabla`, con separación pruebas/producción |
| CLI | `inspeccionar`, `volcar` (JSONL/CSV), `fuentes` |
| CDX, DBC, SQL, Python, servidor | pendientes — ver [docs/DISENO.md](docs/DISENO.md) |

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
