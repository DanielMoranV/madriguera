# madriguera (Python)

Lectura rápida y fiel de tablas Visual FoxPro (DBF, memos FPT, índices CDX)
desde Python, en Windows o Linux, en disco local o en una carpeta compartida.

```python
import madriguera

with madriguera.abrir("/datos/clientes.dbf") as t:
    b = t.buscar("NUM_DOC", "0000012345")
    tabla = t.arrow(sin_borrados=True).pyarrow()

# Escritura, solo en fuentes de pruebas de una configuración:
with madriguera.abrir_escritura("pruebas.clientes", config="madriguera.toml") as e:
    e.cambiar(12, {"TELEFONO": "600123123"})

# Relaciones (del DBC, del código RI o declaradas con [[relacion]]):
for g in madriguera.hijos("ventas.clientes", 12, config="madriguera.toml"):
    print(g["tabla"], g["busqueda"].registros)
```

Documentación completa en el README del repositorio.
