"""Relaciones declaradas en la configuración, con tablas sintéticas."""

import pytest

import madriguera as mg
from conftest import escribir_dbf

CAMPO = [("NUM", "C", 6, 0, 0)]
LINEAS = [("NUM", "C", 8, 0, 0), ("LIN", "C", 2, 0, 0)]


@pytest.fixture
def config(tmp_path):
    """`ventas.pedidos` (P1, P2) y `ventas.lineas` (dos de P1, una de P9
    huérfana, una de P1 borrada), con la relación declarada."""
    carpeta = tmp_path / "ventas"
    carpeta.mkdir()
    escribir_dbf(carpeta / "pedidos.dbf", CAMPO, [(b" ", [b"P1"]), (b" ", [b"P2"])])
    escribir_dbf(
        carpeta / "lineas.dbf",
        LINEAS,
        [
            (b" ", [b"P1", b"1"]),
            (b" ", [b"P9", b"1"]),
            (b" ", [b"P1", b"2"]),
            (b"*", [b"P1", b"3"]),
        ],
    )
    ruta = tmp_path / "madriguera.toml"
    ruta.write_text(
        '[fuentes.ventas]\nruta = "ventas"\n\n'
        '[[relacion]]\nnombre = "pedido_lineas"\n'
        'padre = "ventas.pedidos.NUM"\nhija = "ventas.lineas.NUM"\n'
    )
    return ruta


def test_listar(config):
    cfg = mg.Configuracion(config)
    rels = cfg.relaciones("ventas")
    assert len(rels) == 1
    r = rels[0]
    assert r["nombre"] == "pedido_lineas" and r["origen"] == "declarada"
    assert r["padre"] == {"fuente": "ventas", "tabla": "pedidos", "clave": "NUM", "tag": None}
    assert cfg.relaciones("ventas.lineas") == rels
    assert mg.relaciones("ventas.pedidos", config=config) == rels


def test_hijos_y_padre(config):
    cfg = mg.Configuracion(config)
    [g] = cfg.hijos("ventas.pedidos", 1)
    assert g["tabla"] == "ventas.lineas" and g["clave"] == "P1"
    assert g["relacion"]["nombre"] == "pedido_lineas"
    assert g["busqueda"].numeros == [1, 3]
    assert g["busqueda"].via == "recorrido"
    [g] = mg.padre("ventas.lineas", 3, "pedido_lineas", config=config)
    assert g["busqueda"].numeros == [1]
    assert mg.hijos("ventas.pedidos", 2, config=config)[0]["busqueda"].numeros == []


def test_validar(config):
    [c] = mg.Configuracion(config).validar_relaciones("ventas")
    assert not c["correcta"]
    assert (c["hijos"], c["sin_padre"], c["sin_clave"]) == (3, 1, 0)
    assert c["ejemplos"] == [(2, "P9")]


def test_errores(config):
    cfg = mg.Configuracion(config)
    with pytest.raises(mg.RelacionInvalida, match="no_existe"):
        cfg.hijos("ventas.pedidos", 1, "no_existe")
    with pytest.raises(mg.RelacionInvalida, match="hija"):
        cfg.padre("ventas.pedidos", 1, "pedido_lineas")
