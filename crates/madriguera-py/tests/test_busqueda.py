from datetime import date
from decimal import Decimal

import pytest

import madriguera as mg


def test_indices(docs):
    t = mg.abrir(docs)
    tags = {x["nombre"]: x for x in t.indices()}
    assert set(tags) == {"NUM_DOC", "IMPORTE", "FECHA", "NOMBRE", "DOC_DESC"}
    assert tags["NOMBRE"]["expresion"] == "UPPER(NOMBRE)"
    assert tags["IMPORTE"]["tipo"] == "N"
    assert tags["DOC_DESC"]["descendente"]
    assert all(x["utilizable"] for x in tags.values())


def test_igualdad(docs):
    t = mg.abrir(docs)
    b = t.buscar("num_doc", "0000001003")
    assert b.numeros == [13, 14, 15, 16]
    assert (b.via, b.tag, b.motivo) == ("indice", "NUM_DOC", None)
    assert len(b) == 4
    assert b.registros[0]["NUM_DOC"] == "0000001003"
    assert t.buscar("NUM_DOC", "9999999999").numeros == []
    v = t.buscar("NUM_DOC", "0000001001", modo="verificar")
    assert v.via == "verificada"
    assert [r["_deleted"] for r in v.registros] == [False, False, True, False]


def test_varios_valores(docs):
    t = mg.abrir(docs)
    b = t.buscar("NUM_DOC", valores={"0000001010", "0000001001", "no existe"})
    assert b.numeros == [5, 6, 7, 8, 41, 42, 43, 44]
    assert (b.via, b.tag) == ("indice", "NUM_DOC")
    r = t.buscar("NUM_DOC", valores=["0000001010", "0000001001"], modo="recorrido")
    assert r.numeros == b.numeros and r.via == "recorrido"
    assert t.buscar("IMPORTE", valores=[-30, Decimal("0")], modo="verificar").numeros == [1, 21]
    assert t.buscar("NUM_DOC", valores=[]).numeros == []
    with pytest.raises(ValueError):
        t.buscar("NUM_DOC", "0000001001", valores=["0000001010"])
    with pytest.raises(TypeError):
        t.buscar("NUM_DOC", valores="0000001001")


def test_rangos_y_tipos(docs):
    t = mg.abrir(docs)
    assert t.buscar("IMPORTE", desde=-3, hasta=3).numeros == [19, 20, 21, 22, 23]
    assert t.buscar("IMPORTE", desde=Decimal("-3"), hasta=3.0).numeros == [19, 20, 21, 22, 23]
    assert t.buscar("IMPORTE", hasta=-27).numeros == [1, 2, 3]
    assert t.buscar("FECHA", desde=date(2026, 2, 1), hasta=date(2026, 2, 3)).numeros == [32, 33, 34]
    assert t.buscar("FECHA", date(2026, 2, 28)).numeros == [59]


def test_tag_con_expresion(docs):
    t = mg.abrir(docs)
    b = t.buscar("NOMBRE", "AN", tag=True, prefijo=True, modo="verificar")
    assert len(b) == 31
    assert t.buscar("NOMBRE", "ANDRÉS", tag=True).numeros == [3, 11, 19, 27, 35, 43, 51, 59]


def test_recorrido_y_errores(docs):
    t = mg.abrir(docs)
    b = t.buscar("NUM_DOC", "0000001003", modo="recorrido")
    assert b.numeros == [13, 14, 15, 16] and b.via == "recorrido"
    assert "recorrido" in b.motivo
    with pytest.raises(mg.BusquedaInvalida):
        t.buscar("IMPORTE", "10")
    with pytest.raises(mg.BusquedaInvalida):
        t.buscar("NOEXISTE", "x")
    with pytest.raises(ValueError):
        t.buscar("NUM_DOC")
    with pytest.raises(ValueError):
        t.buscar("NUM_DOC", "x", desde="a")
    with pytest.raises(ValueError):
        t.buscar("NUM_DOC", "x", modo="rapido")
    with pytest.raises(TypeError):
        t.buscar("NUM_DOC", [1])


def test_sin_indice(tipos):
    t = mg.abrir(tipos)
    assert t.indices() == []
    b = t.buscar("CUENTA", 42)
    assert b.numeros == [1] and b.via == "recorrido"
    with pytest.raises(mg.BusquedaInvalida):
        t.buscar("CUENTA", 42, modo="indice")
    with pytest.raises(mg.BusquedaInvalida):
        t.validar_indice()


def test_validar(docs):
    t = mg.abrir(docs)
    informes = t.validar_indice()
    assert len(informes) == 5
    assert all(i["correcto"] and i["entradas"] == 60 for i in informes)
    (solo,) = t.validar_indice(tag="nombre")
    assert solo["expresion"] == "UPPER(NOMBRE)"


def test_busqueda_a_arrow(docs):
    pa = pytest.importorskip("pyarrow")
    t = mg.abrir(docs)
    tabla = t.buscar("NUM_DOC", "0000001003").arrow(columnas=["IMPORTE"]).pyarrow()
    assert tabla.column("_recno").to_pylist() == [13, 14, 15, 16]
    assert tabla.schema.field("IMPORTE").type == pa.decimal128(10, 2)


def test_muchas_busquedas_reutilizan_el_indice(docs):
    t = mg.abrir(docs)
    for i in range(15):
        assert len(t.buscar("NUM_DOC", f"{1000 + i:010d}")) == 4
