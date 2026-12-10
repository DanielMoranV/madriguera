from datetime import date, datetime
from decimal import Decimal

import pytest

import madriguera as mg


def test_abrir_y_estructura(tipos):
    with mg.abrir(tipos) as t:
        assert len(t) == 4
        assert t.codepage == "cp1252"
        nombres = [c["nombre"] for c in t.campos]
        assert nombres == [
            "NOMBRE", "IMPORTE", "CUENTA", "PESO", "SALDO", "FECHA",
            "MOMENTO", "ACTIVO", "NOTAS", "OPCIONAL",
        ]
        opcional = t.campos[-1]
        assert opcional["tipo"] == "N" and opcional["admite_nulo"]
        d = t.diagnostico()
        assert d["registros_fisicos"] == 4 and d["consistente"]
        assert d["memo"].lower().endswith("tipos.fpt")
        assert d["cdx"] is None
    assert t.cerrada
    with pytest.raises(mg.MadrigueraError, match="cerrada"):
        len(t)


def test_valores(tipos):
    t = mg.abrir(tipos)
    r = t.registro(1)
    assert r == {
        "_recno": 1,
        "_deleted": False,
        "NOMBRE": "Peña",
        "IMPORTE": Decimal("1234.50"),
        "CUENTA": 42,
        "PESO": 3.25,
        "SALDO": Decimal("12.3456"),
        "FECHA": date(2026, 12, 10),
        "MOMENTO": datetime(2026, 12, 10, 8, 30, 15, 250000),
        "ACTIVO": True,
        "NOTAS": "Nota con ñ",
        "OPCIONAL": Decimal("7"),
    }
    borrado = t.registro(2)
    assert borrado["_deleted"] is True
    assert borrado["OPCIONAL"] is None  # NULL
    vacio = t.registro(3)
    assert vacio["NOMBRE"] == ""
    assert vacio["IMPORTE"] is None and vacio["FECHA"] is None
    assert vacio["ACTIVO"] is None and vacio["NOTAS"] is None
    roto = t.registro(4)
    assert isinstance(roto["IMPORTE"], mg.Invalido)
    assert roto["IMPORTE"].bruto == b"  12x.5   "
    assert not roto["IMPORTE"]
    assert isinstance(roto["FECHA"], mg.Invalido)
    with pytest.raises(IndexError):
        t.registro(5)


def test_recorridos(tipos):
    t = mg.abrir(tipos)
    assert [r["_recno"] for r in t] == [1, 2, 3, 4]
    assert [r["_recno"] for r in t.recorrer(sin_borrados=True)] == [1, 3, 4]
    assert [r["_recno"] for r in t.recorrer(desde=2, limite=2)] == [2, 3]
    assert [r["_recno"] for r in t.leer(desde=3)] == [3, 4]
    assert t.leer(desde=10) == []


def test_opciones_de_apertura(tipos):
    t = mg.abrir(tipos, recorte="ninguno", memo=False)
    r = t.registro(1)
    assert r["NOMBRE"] == "Peña      "
    assert isinstance(r["NOTAS"], mg.Invalido)
    t = mg.abrir(tipos, codepage="cp850")
    assert t.registro(1)["NOMBRE"] != "Peña"
    with pytest.raises(ValueError):
        mg.abrir(tipos, codepage="klingon")
    with pytest.raises(ValueError):
        mg.abrir(tipos, conteo="otro")


def test_archivo_inexistente(tmp_path):
    with pytest.raises(FileNotFoundError):
        mg.abrir(tmp_path / "no.dbf")
    with pytest.raises(FileNotFoundError):
        mg.abrir("fuente.tabla")  # sin configuración


def test_refrescar(tipos):
    t = mg.abrir(tipos)
    assert not t.cambio() and not t.refrescar()
    datos = tipos.read_bytes()
    reg = datos[-1 - (len(datos) - 1 - (32 + 32 * 11 + 1 + 263)) // 4 : -1]
    tipos.write_bytes(datos[:-1] + reg + b"\x1a")
    assert t.cambio()
    assert t.refrescar()
    assert len(t) == 5


def test_configuracion(tipos, tmp_path):
    toml = tmp_path / "madriguera.toml"
    ruta = str(tipos.parent).replace("\\", "/")
    toml.write_text(f'[fuentes.demo]\nruta = "{ruta}"\ncodepage = "cp1252"\n', encoding="utf-8")
    cfg = mg.Configuracion(toml)
    assert [f["nombre"] for f in cfg.fuentes()] == ["demo"]
    assert "tipos" in [n.lower() for n in cfg.tablas("demo")]
    assert len(cfg.abrir("demo.TIPOS")) == 4
    assert len(mg.abrir("demo.tipos", config=toml)) == 4
    assert len(mg.abrir("demo.tipos", config=cfg)) == 4
    with pytest.raises(mg.MadrigueraError):
        cfg.abrir("otra.tipos")
    malo = tmp_path / "malo.toml"
    malo.write_text("[fuentes.x]\nruta = 3\n", encoding="utf-8")
    with pytest.raises(mg.ConfiguracionInvalida):
        mg.Configuracion(malo)
