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

Las relaciones entre tablas (del DBC, del código de integridad referencial
y las declaradas con `[[relacion]]` en la configuración) se navegan con
`hijos` y `padre`:

    for g in madriguera.hijos("ventas.pedidos", 12, config="madriguera.toml"):
        print(g["tabla"], g["busqueda"].registros)

Ver la documentación de `Tabla`, `Escritor` y `Configuracion`.
"""

import os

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
    RelacionInvalida,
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
    "RelacionInvalida",
    "Tabla",
    "ValorNoValido",
    "__version__",
    "abrir",
    "abrir_escritura",
    "hijos",
    "padre",
    "relaciones",
]


def _configuracion(config):
    if isinstance(config, Configuracion):
        return config
    if config is None:
        config = os.environ.get("MADRIGUERA_CONFIG")
        if config is None:
            raise FileNotFoundError(
                "no hay configuración de fuentes (parámetro config o variable MADRIGUERA_CONFIG)"
            )
    return Configuracion(config)


def relaciones(objetivo, *, config=None):
    """Relaciones de `fuente` o de `fuente.tabla`. Ver `Configuracion.relaciones`."""
    return _configuracion(config).relaciones(objetivo)


def hijos(tabla, recno, relacion=None, *, config=None):
    """Hijos vivos de un registro. Ver `Configuracion.hijos`."""
    return _configuracion(config).hijos(tabla, recno, relacion)


def padre(tabla, recno, relacion=None, *, config=None):
    """Padre vivo de un registro. Ver `Configuracion.padre`."""
    return _configuracion(config).padre(tabla, recno, relacion)
