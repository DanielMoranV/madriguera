"""Escritura en fuentes de pruebas desde Python, con tablas sintéticas."""

import json
import shutil
from datetime import date
from decimal import Decimal

import pytest

import madriguera as mg


@pytest.fixture
def entorno(tmp_path, tipos, docs):
    """Configuración con una fuente de producción y su copia de pruebas,
    que tiene `tipos` (memo y NULL) y `docs` (CDX)."""
    raiz = tmp_path / "fuentes"
    (raiz / "prod").mkdir(parents=True)
    prueba = raiz / "prueba"
    prueba.mkdir()
    shutil.copy(tipos, prueba / "tipos.dbf")
    shutil.copy(tipos.with_suffix(".fpt"), prueba / "tipos.fpt")
    shutil.copy(docs, prueba / "docs.dbf")
    shutil.copy(docs.with_suffix(".cdx"), prueba / "docs.cdx")
    config = raiz / "madriguera.toml"
    config.write_text(
        '[fuentes.prod]\nruta = "prod"\n\n'
        '[fuentes.prueba]\nruta = "prueba"\nmodo = "escritura"\nprueba_de = "prod"\n'
    )
    return config, prueba


def leer(config, tabla, recno):
    with mg.abrir(f"prueba.{tabla}", config=config) as t:
        return t.registro(recno)


def test_cambiar_con_valores_de_python(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        r = e.cambiar(
            1,
            {
                "nombre": "Juan",
                "IMPORTE": 10.5,
                "FECHA": "2026-03-04",
                "ACTIVO": False,
                "NOTAS": "otra nota",
                "OPCIONAL": None,
                "SALDO": Decimal("1.2345"),
            },
        )
    assert r["escrito"] and r["aplicar"]
    assert r["operacion"] == "cambiar" and r["recno"] == 1
    assert r["cambios"]["NOMBRE"] == {"antes": "Peña", "despues": "Juan"}
    assert r["cambios"]["IMPORTE"]["despues"] == Decimal("10.5")
    x = leer(config, "tipos", 1)
    assert x["NOMBRE"] == "Juan"
    assert x["IMPORTE"] == Decimal("10.50")
    assert x["FECHA"] == date(2026, 3, 4)
    assert x["ACTIVO"] is False
    assert x["NOTAS"] == "otra nota"
    assert x["OPCIONAL"] is None
    assert x["SALDO"] == Decimal("1.2345")


def test_none_deja_en_blanco_si_no_admite_null(entorno):
    config, prueba = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        e.cambiar(1, {"IMPORTE": None, "FECHA": None})
    assert leer(config, "tipos", 1)["IMPORTE"] is None
    datos = (prueba / "tipos.dbf").read_bytes()
    # Como BLANK de VFP: espacios, no NULL.
    assert b"          " in datos


def test_simular_no_toca_nada(entorno):
    config, prueba = entorno
    antes = (prueba / "tipos.dbf").read_bytes()
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        r = e.cambiar(1, {"NOMBRE": "Otro"}, simular=True)
        a = e.agregar({"NOMBRE": "Nuevo"}, simular=True)
    assert not r["escrito"] and not r["aplicar"]
    assert r["cambios"]["NOMBRE"]["despues"] == "Otro"
    assert not a["escrito"] and a["recno"] == 5
    assert (prueba / "tipos.dbf").read_bytes() == antes


def test_si_coincide(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        with pytest.raises(mg.RegistroCambio, match="NOMBRE"):
            e.cambiar(1, {"NOMBRE": "X"}, si_coincide={"NOMBRE": "Otro"})
        r = e.cambiar(1, {"NOMBRE": "X"}, si_coincide={"NOMBRE": "Peña", "IMPORTE": "1234.5"})
        assert r["escrito"]
        with pytest.raises(mg.RegistroCambio):
            e.borrar(1, si_coincide={"NOMBRE": "Peña"})
    assert leer(config, "tipos", 1)["NOMBRE"] == "X"


def test_borrar_y_recuperar(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        r = e.borrar(3)
        assert r["borrado"] == {"antes": False, "despues": True}
        assert r["cascada"] == []
        assert leer(config, "tipos", 3)["_deleted"] is True
        e.recuperar(3)
    assert leer(config, "tipos", 3)["_deleted"] is False


def test_alta(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        a = e.agregar({"NOMBRE": "Nuevo", "IMPORTE": 3, "MOMENTO": "2026-03-04T10:20:30"})
    assert a["escrito"] and a["recno"] == 5
    assert a["valores"]["NOMBRE"] == "Nuevo"
    with mg.abrir("prueba.tipos", config=config) as t:
        assert len(t) == 5
        x = t.registro(5)
    assert x["IMPORTE"] == Decimal("3.00")
    assert x["MOMENTO"].hour == 10


def test_campo_indexado_mantiene_el_cdx(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.docs", config=config) as e:
        info = e.escribible()
        # El tag descendente DOC_DESC también se mantiene (fase 12).
        assert info["campos_bloqueados"] == {}
        assert "IMPORTE" in info["campos_libres"]
        e.cambiar(1, {"NUM_DOC": "9999999999"})
        e.cambiar(2, {"IMPORTE": "77.25", "NOMBRE": "Zoe"})
    with mg.abrir("prueba.docs", config=config) as t:
        assert all(i["correcto"] for i in t.validar_indice())
        b = t.buscar("IMPORTE", Decimal("77.25"), modo="indice")
        assert b.numeros == [2]
        b = t.buscar("DOC_DESC", "9999999999", tag=True, modo="indice")
        assert b.numeros == [1]


def test_errores(entorno):
    config, _ = entorno
    with mg.abrir_escritura("prueba.tipos", config=config) as e:
        with pytest.raises(mg.ValorNoValido):
            e.cambiar(1, {"IMPORTE": 1e12})
        with pytest.raises(mg.ValorNoValido):
            e.cambiar(1, {"FECHA": "04/03/2026"})
        with pytest.raises(mg.BusquedaInvalida):
            e.cambiar(1, {"NOEXISTE": 1})
        with pytest.raises(TypeError):
            e.cambiar(1, {"NOMBRE": [1]})
        with pytest.raises(IndexError):
            e.cambiar(99, {"NOMBRE": "x"})
    assert e.cerrado
    with pytest.raises(mg.MadrigueraError, match="cerrado"):
        e.cambiar(1, {"NOMBRE": "x"})
    with pytest.raises(mg.ConfiguracionInvalida):
        mg.abrir_escritura("prod.tipos", config=config)
    with pytest.raises(ValueError, match="fuente.tabla"):
        mg.abrir_escritura(str(entorno[1] / "tipos.dbf"), config=config)


def test_auditoria(entorno, tmp_path):
    config, _ = entorno
    ruta = tmp_path / "auditoria.jsonl"
    cfg = mg.Configuracion(config)
    with cfg.abrir_escritura("prueba.tipos", auditoria=ruta) as e:
        e.cambiar(1, {"NOMBRE": "A"})
        e.cambiar(1, {"NOMBRE": "A"})  # sin cambios: no se anota
        e.cambiar(1, {"NOMBRE": "B"}, simular=True)  # simulado: tampoco
        e.agregar({"NOMBRE": "C"})
    lineas = [json.loads(x) for x in ruta.read_text().splitlines()]
    assert [x["operacion"] for x in lineas] == ["cambiar", "agregar"]
    assert lineas[0]["tabla"] == "prueba.tipos"
    assert lineas[0]["cambios"]["NOMBRE"]["despues"] == "A"
    assert "fecha" in lineas[0]


def test_produccion_con_permisos(tmp_path, tipos):
    """Fuente de producción: solo las tablas y operaciones de `permisos`, y
    la auditoría de la configuración siempre, aunque se pida otra."""
    carpeta = tmp_path / "prod"
    carpeta.mkdir()
    shutil.copy(tipos, carpeta / "tipos.dbf")
    shutil.copy(tipos.with_suffix(".fpt"), carpeta / "tipos.fpt")
    config = tmp_path / "madriguera.toml"
    config.write_text(
        '[fuentes.prod]\nruta = "prod"\nmodo = "produccion"\n'
        'auditoria = "auditoria.jsonl"\n'
        '[fuentes.prod.permisos]\nTIPOS = ["agregar"]\n'
    )
    cfg = mg.Configuracion(config)
    [fuente] = cfg.fuentes()
    assert fuente["modo"] == "produccion"
    assert fuente["permisos"] == {"TIPOS": ["agregar"]}
    otra = tmp_path / "otra.jsonl"
    with cfg.abrir_escritura("prod.tipos", auditoria=otra) as e:
        assert "permisos" in e.escribible()["cambios"]["no"]
        with pytest.raises(mg.EscrituraNoPermitida, match="no permite cambiar"):
            e.cambiar(1, {"NOMBRE": "X"})
        with pytest.raises(mg.EscrituraNoPermitida, match="no permite borrar"):
            e.borrar(1)
        alta = e.agregar({"NOMBRE": "NUEVO"})
    lineas = [
        json.loads(x) for x in (tmp_path / "auditoria.jsonl").read_text().splitlines()
    ]
    assert [(x["tabla"], x["operacion"], x["recno"]) for x in lineas] == [
        ("prod.tipos", "agregar", alta["recno"])
    ]
    assert not otra.exists()
