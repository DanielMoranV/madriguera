"""Madriguera: tablas Visual FoxPro (DBF, FPT, CDX) desde Python.

    import madriguera

    with madriguera.abrir("/datos/clientes.dbf") as t:
        b = t.buscar("NUM_DOC", "0000012345")
        print(b.via, b.registros)
        tabla = t.arrow(sin_borrados=True).pyarrow()

Las tablas se abren en solo lectura. Ver la documentación de `Tabla`.
"""

from ._madriguera import (
    ArchivoCambio,
    BusquedaInvalida,
    Busqueda,
    Configuracion,
    ConfiguracionInvalida,
    DatosInvalidos,
    ExpresionNoSoportada,
    IndiceInconsistente,
    IndiceInvalido,
    Invalido,
    IteradorRegistros,
    LectorArrow,
    MadrigueraError,
    Ocupado,
    Tabla,
    __version__,
    abrir,
)

__all__ = [
    "ArchivoCambio",
    "Busqueda",
    "BusquedaInvalida",
    "Configuracion",
    "ConfiguracionInvalida",
    "DatosInvalidos",
    "ExpresionNoSoportada",
    "IndiceInconsistente",
    "IndiceInvalido",
    "Invalido",
    "IteradorRegistros",
    "LectorArrow",
    "MadrigueraError",
    "Ocupado",
    "Tabla",
    "__version__",
    "abrir",
]
