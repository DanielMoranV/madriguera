from datetime import date, datetime
from decimal import Decimal

import pytest

import madriguera as mg

pa = pytest.importorskip("pyarrow")


def test_esquema_y_valores(tipos):
    t = mg.abrir(tipos)
    tabla = pa.table(t.arrow())
    assert tabla.schema.types == [
        pa.uint32(), pa.bool_(), pa.string(), pa.decimal128(10, 2), pa.int32(),
        pa.float64(), pa.decimal128(19, 4), pa.date32(), pa.timestamp("ms"),
        pa.bool_(), pa.large_string(), pa.decimal128(5, 0),
    ]
    filas = tabla.to_pylist()
    assert filas[0]["IMPORTE"] == Decimal("1234.50")
    assert filas[0]["FECHA"] == date(2026, 12, 10)
    assert filas[0]["MOMENTO"] == datetime(2026, 12, 10, 8, 30, 15, 250000)
    assert filas[0]["NOTAS"] == "Nota con ñ"
    assert filas[1]["OPCIONAL"] is None
    assert filas[1]["_deleted"] is True
    # Los inválidos son nulos por omisión.
    assert filas[3]["IMPORTE"] is None and filas[3]["FECHA"] is None
    # Coincide con la lectura por diccionarios (salvo inválidos).
    for d, a in zip(t.leer(), filas):
        for k, v in d.items():
            if not isinstance(v, mg.Invalido):
                assert a[k] == v, k


def test_opciones(tipos):
    t = mg.abrir(tipos)
    tabla = t.arrow(columnas=["importe", "SALDO"], numericos="float", sin_borrados=True).pyarrow()
    assert tabla.column_names == ["_recno", "_deleted", "IMPORTE", "SALDO"]
    assert tabla.schema.field("IMPORTE").type == pa.float64()
    assert tabla.column("_recno").to_pylist() == [1, 3, 4]
    assert tabla.column("SALDO").to_pylist()[0] == pytest.approx(12.3456)
    # Lotes pequeños y límite.
    lector = pa.RecordBatchReader.from_stream(t.arrow(desde=2, limite=3, lote=2))
    lotes = list(lector)
    assert [b.num_rows for b in lotes] == [2, 1]
    with pytest.raises(ValueError):
        t.arrow(columnas=["NOEXISTE"])
    with pytest.raises(ValueError):
        t.arrow(numericos="entero")


def test_invalidos_como_error(tipos):
    t = mg.abrir(tipos)
    with pytest.raises(Exception, match="registro 4, campo IMPORTE"):
        pa.table(t.arrow(invalidos="error"))


def test_lector_se_consume_una_vez(tipos):
    t = mg.abrir(tipos)
    lector = t.arrow()
    assert pa.schema(lector).names[:2] == ["_recno", "_deleted"]
    assert "pendiente" in repr(lector)
    pa.table(lector)
    assert "consumido" in repr(lector)
    with pytest.raises(mg.MadrigueraError):
        pa.table(lector)


def test_tabla_cerrada_no_corta_un_lector(tipos):
    t = mg.abrir(tipos)
    lector = t.arrow()
    t.cerrar()
    assert pa.table(lector).num_rows == 4


def test_duckdb(tipos):
    duckdb = pytest.importorskip("duckdb")
    t = mg.abrir(tipos)
    lector = t.arrow(sin_borrados=True)  # sin pasar por pyarrow
    assert duckdb.sql("select count(*) from lector").fetchall() == [(3,)]


def test_polars(tipos):
    pl = pytest.importorskip("polars")
    df = pl.DataFrame(mg.abrir(tipos).arrow(columnas=["IMPORTE"]))
    assert df.columns == ["_recno", "_deleted", "IMPORTE"]
    assert df["IMPORTE"].to_list()[0] == Decimal("1234.50")
