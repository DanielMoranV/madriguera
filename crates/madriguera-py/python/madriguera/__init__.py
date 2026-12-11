"""Madriguera: tablas Visual FoxPro (DBF, FPT, CDX) desde Python.

    import madriguera

    with madriguera.abrir("/datos/clientes.dbf") as t:
        b = t.buscar("NUM_DOC", "0000012345")
        print(b.via, b.registros)
        tabla = t.arrow(sin_borrados=True).pyarrow()

`abrir` abre en solo lectura. Para escribir en una fuente de pruebas
(`modo = "escritura"` con `prueba_de`) se usa `abrir_escritura`:

    with madriguera.abrir_escritura("pruebas.clientes", config="madriguera.toml") as e:
        e.cambiar(12, {"TELEFONO": "600123123"}, si_coincide={"CODIGO": "C0012"})

Ver la documentación de `Tabla` y de `Escritor`.
"""

from ._madriguera import (
    ArchivoCambio,
    Bloqueado,
    BusquedaInvalida,
    Busqueda,
    Configuracion,
    ConfiguracionInvalida,
    DatosInvalidos,
    Escritor,
    EscrituraNoPermitida,
    ExpresionNoSoportada,
    IndiceInconsistente,
    IndiceInvalido,
    Invalido,
    IteradorRegistros,
    LectorArrow,
    MadrigueraError,
    Ocupado,
    RegistroCambio,
    Tabla,
    ValorNoValido,
    __version__,
    abrir,
    abrir_escritura,
)

__all__ = [
    "ArchivoCambio",
    "Bloqueado",
    "Busqueda",
    "BusquedaInvalida",
    "Configuracion",
    "ConfiguracionInvalida",
    "DatosInvalidos",
    "Escritor",
    "EscrituraNoPermitida",
    "ExpresionNoSoportada",
    "IndiceInconsistente",
    "IndiceInvalido",
    "Invalido",
    "IteradorRegistros",
    "LectorArrow",
    "MadrigueraError",
    "Ocupado",
    "RegistroCambio",
    "Tabla",
    "ValorNoValido",
    "__version__",
    "abrir",
    "abrir_escritura",
]
