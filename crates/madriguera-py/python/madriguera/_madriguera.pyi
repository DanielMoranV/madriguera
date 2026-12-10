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

class Configuracion:
    def __init__(self, ruta: Ruta) -> None: ...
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
