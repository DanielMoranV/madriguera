//! Tablas DBF.

mod cabecera;
pub(crate) mod codificar;
mod tabla;
pub(crate) use tabla::decodificar_fecha;
mod valor;

pub use cabecera::{
    Cabecera, Campo, ErrorCabecera, Formato, TipoCampo, CAMPO_AUTOINC, CAMPO_BINARIO, CAMPO_NULO,
    CAMPO_SISTEMA, TABLA_CDX, TABLA_DBC, TABLA_MEMO,
};
pub use tabla::{
    ConteoRegistros, Diagnostico, Esquema, OpcionesApertura, Recorrido, Recorte, Registro, Tabla,
    BANDERA_ACTIVO, BANDERA_BORRADO, MARCA_EOF,
};
pub(crate) use valor::hex as valor_hex;
pub use valor::Valor;
