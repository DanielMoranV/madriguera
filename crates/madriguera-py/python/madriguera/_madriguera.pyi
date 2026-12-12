from collections.abc import Iterator
from datetime import date, datetime
from decimal import Decimal
from os import PathLike
from typing import Any, Iterable, Literal, Optional, TypedDict, Union

__version__: str

Ruta = Union[str, PathLike[str]]
Valor = Union[str, int, float, Decimal, bool, date, datetime, bytes, "Invalido", None]
"""Valor de un campo. NULL y los valores en blanco (fecha, número, lógico o
memo vacíos) son None. Un texto en blanco es ""."""

Buscable = Union[str, int, float, Decimal, bool, date, datetime]
Escribible = Union[str, int, float, Decimal, bool, date, datetime, bytes, None]
"""Valor para escribir. None es NULL si el campo lo admite; si no, el campo
en blanco. Un texto en un campo numérico, fecha o lógico se interpreta
("12.50", "2026-03-04", "2026-03-04T10:20:30", "T")."""
Conteo = Literal["fisico", "cabecera"]
Recorte = Literal["ninguno", "derecha", "ambos"]
Modo = Literal["auto", "indice", "verificar", "recorrido"]

class MadrigueraError(Exception): ...
class Ocupado(MadrigueraError):
    """Otro proceso tiene bloqueado el rango (bloqueo SMB). Reintentar."""
class ArchivoCambio(MadrigueraError):
    """El archivo cambió durante la operación. Reintentar."""
class DatosInvalidos(MadrigueraError): ...
class IndiceInvalido(MadrigueraError): ...
class IndiceInconsistente(MadrigueraError): ...
class ExpresionNoSoportada(MadrigueraError): ...
class BusquedaInvalida(MadrigueraError): ...
class ConfiguracionInvalida(MadrigueraError): ...
class Bloqueado(MadrigueraError):
    """Otro usuario tiene bloqueado lo que hay que escribir. No se escribió
    nada; reintentar."""
class EscrituraNoPermitida(MadrigueraError):
    """La tabla o el campo no se puede escribir sin romper algo que el motor
    no mantiene. No se escribió nada."""
class ValorNoValido(MadrigueraError):
    """El valor no cabe en el campo o no corresponde a su tipo."""
class RegistroCambio(MadrigueraError):
    """El registro no tiene los valores de `si_coincide`."""

class RelacionInvalida(MadrigueraError):
    """La relación no existe, está mal declarada o no se puede seguir."""

class Invalido:
    """Valor que no se pudo interpretar; es falso en contexto booleano."""
    @property
    def bruto(self) -> bytes: ...
    @property
    def motivo(self) -> str: ...

class Campo(TypedDict):
    nombre: str
    tipo: str
    longitud: int
    decimales: int
    admite_nulo: bool
    binario: bool
    autoincremental: bool

class Tag(TypedDict):
    nombre: str
    expresion: str
    filtro: Optional[str]
    longitud_clave: int
    tipo: Optional[str]
    unico: bool
    descendente: bool
    utilizable: bool
    motivo: Optional[str]

def abrir(
    tabla: Ruta,
    *,
    config: Union[Ruta, "Configuracion", None] = None,
    codepage: Optional[str] = None,
    codepage_por_omision: Optional[str] = None,
    conteo: Optional[Conteo] = None,
    recorte: Optional[Recorte] = None,
    memo: Optional[bool] = None,
) -> "Tabla":
    """Abre una tabla por ruta o por nombre `fuente.tabla`."""

def abrir_escritura(
    tabla: str,
    *,
    config: Union[Ruta, "Configuracion", None] = None,
    espera_bloqueo: float = 3.0,
    auditoria: Optional[Ruta] = None,
) -> "Escritor":
    """Abre `fuente.tabla` de una fuente en modo escritura (copia de pruebas)."""

class Configuracion:
    def __init__(self, ruta: Ruta) -> None: ...
    def abrir_escritura(
        self,
        nombre: str,
        *,
        espera_bloqueo: float = 3.0,
        auditoria: Optional[Ruta] = None,
    ) -> "Escritor": ...
    def fuentes(self) -> list[dict[str, Any]]: ...
    def tablas(self, fuente: str) -> list[str]: ...
    def abrir(
        self,
        nombre: str,
        *,
        codepage: Optional[str] = None,
        codepage_por_omision: Optional[str] = None,
        conteo: Optional[Conteo] = None,
        recorte: Optional[Recorte] = None,
        memo: Optional[bool] = None,
    ) -> "Tabla": ...
    def relaciones(self, objetivo: str) -> list[dict[str, Any]]:
        """Relaciones de `fuente` o `fuente.tabla`: `nombre`, `padre` y `hija`
        (`fuente`, `tabla`, `clave`, `tag`) y `origen` ("dbc", "ri" o
        "declarada")."""
    def hijos(
        self, tabla: str, recno: int, relacion: Optional[str] = None
    ) -> list[dict[str, Any]]:
        """Hijos vivos del registro, por relación: `relacion`, `tabla`,
        `clave` y `busqueda` (`Busqueda`)."""
    def padre(
        self, tabla: str, recno: int, relacion: Optional[str] = None
    ) -> list[dict[str, Any]]:
        """Padre vivo del registro; como `hijos`."""
    def validar_relaciones(
        self, fuente: str, relacion: Optional[str] = None
    ) -> list[dict[str, Any]]:
        """Hijos vivos sin padre vivo, por relación: `correcta`, `hijos`,
        `sin_padre`, `sin_clave` y `ejemplos` (`(recno, clave)`)."""

class Tabla:
    @property
    def ruta(self) -> str: ...
    @property
    def codepage(self) -> str: ...
    @property
    def campos(self) -> list[Campo]: ...
    @property
    def cerrada(self) -> bool: ...
    def diagnostico(self) -> dict[str, Any]: ...
    def __len__(self) -> int: ...
    def registro(self, numero: int) -> dict[str, Valor]: ...
    def __iter__(self) -> "IteradorRegistros": ...
    def recorrer(
        self, desde: int = 1, limite: Optional[int] = None, sin_borrados: bool = False
    ) -> "IteradorRegistros": ...
    def leer(
        self, desde: int = 1, limite: Optional[int] = None, sin_borrados: bool = False
    ) -> list[dict[str, Valor]]: ...
    def arrow(
        self,
        desde: int = 1,
        limite: Optional[int] = None,
        sin_borrados: bool = False,
        columnas: Optional[list[str]] = None,
        numericos: Literal["decimal", "float"] = "decimal",
        invalidos: Literal["nulo", "error"] = "nulo",
        lote: int = 65536,
    ) -> "LectorArrow": ...
    def buscar(
        self,
        campo: str,
        valor: Optional[Buscable] = None,
        *,
        valores: Optional[Iterable[Buscable]] = None,
        desde: Optional[Buscable] = None,
        hasta: Optional[Buscable] = None,
        prefijo: bool = False,
        tag: bool = False,
        modo: Modo = "auto",
    ) -> "Busqueda": ...
    def indices(self) -> list[Tag]: ...
    def validar_indice(
        self, tag: Optional[str] = None, detalle: int = 10
    ) -> list[dict[str, Any]]: ...
    def cambio(self) -> bool: ...
    def refrescar(self) -> bool: ...
    def cerrar(self) -> None: ...
    def __enter__(self) -> "Tabla": ...
    def __exit__(self, *args: object) -> bool: ...

class IteradorRegistros(Iterator[dict[str, Valor]]):
    def __iter__(self) -> "IteradorRegistros": ...
    def __next__(self) -> dict[str, Valor]: ...

class Busqueda:
    @property
    def registros(self) -> list[dict[str, Valor]]: ...
    @property
    def numeros(self) -> list[int]: ...
    @property
    def via(self) -> Literal["indice", "verificada", "recorrido"]: ...
    @property
    def tag(self) -> Optional[str]: ...
    @property
    def motivo(self) -> Optional[str]: ...
    def arrow(
        self,
        columnas: Optional[list[str]] = None,
        numericos: Literal["decimal", "float"] = "decimal",
        invalidos: Literal["nulo", "error"] = "nulo",
        lote: int = 65536,
    ) -> "LectorArrow": ...
    def __len__(self) -> int: ...

class LectorArrow:
    """Flujo Arrow (interfaz PyCapsule); se consume una sola vez."""
    @property
    def columnas(self) -> list[str]: ...
    def __arrow_c_schema__(self) -> object: ...
    def __arrow_c_stream__(self, requested_schema: object = None) -> object: ...
    def pyarrow(self) -> Any:
        """Lee todo a un pyarrow.Table."""
    def pandas(self) -> Any:
        """Lee todo a un pandas.DataFrame."""

class Escritor:
    """Tabla de una fuente de pruebas abierta para escribir, con los bloqueos
    de Visual FoxPro 9. Las escrituras se aplican salvo con `simular=True`."""
    @property
    def nombre(self) -> str: ...
    @property
    def cerrado(self) -> bool: ...
    def escribible(self) -> dict[str, Any]: ...
    def cambiar(
        self,
        recno: int,
        valores: dict[str, Escribible],
        *,
        si_coincide: Optional[dict[str, Escribible]] = None,
        simular: bool = False,
    ) -> dict[str, Any]:
        """REPLACE. Si cambia la clave de un trigger de integridad referencial
        en cascada del asistente de VFP, la propaga a los hijos vivos; el
        resultado los lista en `cascada` (`[{"tabla", "recno"}]`)."""
    def borrar(
        self,
        recno: int,
        *,
        si_coincide: Optional[dict[str, Escribible]] = None,
        simular: bool = False,
    ) -> dict[str, Any]
        """DELETE. Si el DBC tiene el trigger de integridad referencial en
        cascada del asistente de VFP, da de baja también los hijos; el
        resultado los lista en `cascada` (`[{"tabla", "recno"}]`)."""
    def recuperar(
        self,
        recno: int,
        *,
        si_coincide: Optional[dict[str, Escribible]] = None,
        simular: bool = False,
    ) -> dict[str, Any]: ...
    def agregar(
        self, valores: Optional[dict[str, Escribible]] = None, *, simular: bool = False
    ) -> dict[str, Any]: ...
    def cerrar(self) -> None: ...
    def __enter__(self) -> "Escritor": ...
    def __exit__(self, *args: object) -> bool: ...
