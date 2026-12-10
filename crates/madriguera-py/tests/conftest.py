"""Datos sintéticos para las pruebas. Nunca se usan tablas reales."""

import os
import shutil
import struct
import subprocess
from datetime import date
from pathlib import Path

import pytest

RAIZ = Path(__file__).resolve().parents[3]


def _campo(nombre, tipo, largo, dec=0, flags=0, desplazamiento=0):
    d = bytearray(32)
    d[: len(nombre)] = nombre.encode("ascii")
    d[11] = ord(tipo)
    d[12:16] = struct.pack("<I", desplazamiento)
    d[16] = largo
    d[17] = dec
    d[18] = flags
    return bytes(d)


def escribir_dbf(ruta, campos, registros, flags=0, codepage=0x03):
    """`campos`: (nombre, tipo, largo, dec, flags); `registros`: (bandera, [bytes])."""
    largo_cab = 32 + 32 * len(campos) + 1 + 263
    largo_reg = 1 + sum(c[2] for c in campos)
    cab = bytearray(32)
    cab[0] = 0x30
    cab[1:4] = bytes([126, 12, 10])
    cab[4:8] = struct.pack("<I", len(registros))
    cab[8:10] = struct.pack("<H", largo_cab)
    cab[10:12] = struct.pack("<H", largo_reg)
    cab[28] = flags
    cab[29] = codepage
    desp = 1
    for nombre, tipo, largo, dec, fl in campos:
        cab += _campo(nombre, tipo, largo, dec, fl, desp)
        desp += largo
    cab += b"\r" + bytes(263)
    datos = bytearray(cab)
    for bandera, valores in registros:
        fila = bytearray(bandera)
        for (nombre, _t, largo, _d, _f), v in zip(campos, valores):
            assert len(v) <= largo, nombre
            fila += v + b" " * (largo - len(v))
        assert len(fila) == largo_reg
        datos += fila
    datos += b"\x1a"
    Path(ruta).write_bytes(datos)


class Fpt:
    def __init__(self, bloque=64):
        self.bloque = bloque
        self.datos = bytearray()

    def agregar(self, texto, tipo=1):
        n = 512 // self.bloque + len(self.datos) // self.bloque
        self.datos += struct.pack(">II", tipo, len(texto)) + texto
        resto = len(self.datos) % self.bloque
        if resto:
            self.datos += bytes(self.bloque - resto)
        return n

    def escribir(self, ruta):
        siguiente = 512 // self.bloque + len(self.datos) // self.bloque
        cab = bytearray(512)
        cab[0:4] = struct.pack(">I", siguiente)
        cab[6:8] = struct.pack(">H", self.bloque)
        Path(ruta).write_bytes(bytes(cab) + bytes(self.datos))


def juliano(f: date) -> int:
    return f.toordinal() + 1721425


def fecha_hora(f: date, ms: int) -> bytes:
    return struct.pack("<ii", juliano(f), ms)


CAMPOS_TIPOS = [
    ("NOMBRE", "C", 10, 0, 0),
    ("IMPORTE", "N", 10, 2, 0),
    ("CUENTA", "I", 4, 0, 0),
    ("PESO", "B", 8, 2, 0),
    ("SALDO", "Y", 8, 4, 0),
    ("FECHA", "D", 8, 0, 0),
    ("MOMENTO", "T", 8, 0, 0),
    ("ACTIVO", "L", 1, 0, 0),
    ("NOTAS", "M", 4, 0, 0),
    ("OPCIONAL", "N", 5, 0, 0x02),
    ("_NullFlags", "0", 1, 0, 0x05),
]


@pytest.fixture
def tipos(tmp_path):
    """Tabla con todos los tipos habituales, memo, NULL, borrado e inválido."""
    memo = Fpt()
    nota = memo.agregar("Nota con ñ".encode("cp1252"))
    momento = ((8 * 3600 + 30 * 60 + 15) * 1000) + 250
    registros = [
        (b" ", [
            "Peña".encode("cp1252"), b"   1234.50", struct.pack("<i", 42),
            struct.pack("<d", 3.25), struct.pack("<q", 123456), b"20261210",
            fecha_hora(date(2026, 12, 10), momento), b"T", struct.pack("<I", nota),
            b"    7", b"\x00",
        ]),
        (b"*", [
            b"Borrado", b"     -1.00", struct.pack("<i", -5), struct.pack("<d", 0.0),
            struct.pack("<q", -10000), b"20260101", fecha_hora(date(2026, 1, 1), 0),
            b"F", struct.pack("<I", 0), b"     ", b"\x01",
        ]),
        (b" ", [
            b"", b"", struct.pack("<i", 0), struct.pack("<d", 0.0), struct.pack("<q", 0),
            b"", bytes(8), b" ", struct.pack("<I", 0), b"    5", b"\x00",
        ]),
        (b" ", [
            b"Roto", b"  12x.5", struct.pack("<i", 1), struct.pack("<d", 1.0),
            struct.pack("<q", 0), b"20261301", bytes(8), b"T", struct.pack("<I", 0),
            b"    1", b"\x00",
        ]),
    ]
    ruta = tmp_path / "tipos.dbf"
    escribir_dbf(ruta, CAMPOS_TIPOS, registros, flags=0x02)
    memo.escribir(tmp_path / "tipos.fpt")
    return ruta


@pytest.fixture(scope="session")
def docs(tmp_path_factory):
    """docs.dbf + docs.cdx generados por el constructor CDX de las pruebas
    de Rust (contrastado con el lector Python en producción)."""
    existente = os.environ.get("MADRIGUERA_FIXTURES")
    if existente:
        return Path(existente) / "docs.dbf"
    if not shutil.which("cargo"):
        pytest.skip("sin cargo ni MADRIGUERA_FIXTURES para generar el CDX")
    destino = tmp_path_factory.mktemp("cdx")
    subprocess.run(
        ["cargo", "test", "-q", "-p", "madriguera", "--test", "cdx", "volcado", "--", "--ignored"],
        cwd=RAIZ,
        env={**os.environ, "MADRIGUERA_VOLCADO": str(destino)},
        check=True,
    )
    return destino / "docs.dbf"
