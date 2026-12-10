# madriguera (Python)

Lectura rápida y fiel de tablas Visual FoxPro (DBF, memos FPT, índices CDX)
desde Python, en Windows o Linux, en disco local o en una carpeta compartida.

```python
import madriguera

with madriguera.abrir("/datos/clientes.dbf") as t:
    b = t.buscar("NUM_DOC", "0000012345")
    tabla = t.arrow(sin_borrados=True).pyarrow()
```

Documentación completa en el README del repositorio.
