//! Codificación de claves de índice.
//!
//! Un CDX compara las claves byte a byte. Para que eso ordene bien los números
//! y las fechas, FoxPro los transforma antes de guardarlos:
//!
//! - **Numéricos y fechas**: un `double` IEEE 754 en big-endian. Si es
//!   positivo se invierte el bit de signo; si es negativo se invierten todos los
//!   bits. Así el orden de bytes coincide con el orden numérico. Las fechas se
//!   guardan como su día juliano.
//! - **Caracteres**: los bytes tal cual en la codepage de la tabla, rellenados
//!   con espacios (colación `MACHINE`). Otras colaciones (`GENERAL`...) usan
//!   pesos distintos y aún no se reproducen.
//! - **Lógicos**: `T` o `F`.
//!
//! PENDIENTE DE VERIFICAR CONTRA VFP REAL: la codificación de fechas, de
//! fecha-hora y de enteros `I`. El comando `validar-indice` lo comprueba sobre
//! tablas reales: evalúa la expresión de cada entrada y compara los bytes.

use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};

/// Día juliano de una fecha.
pub fn juliano(f: NaiveDate) -> i64 {
    f.num_days_from_ce() as i64 + 1_721_425
}

/// `double` ordenable byte a byte.
pub fn doble_ordenable(valor: f64) -> [u8; 8] {
    // -0.0 y 0.0 deben dar la misma clave.
    let valor = if valor == 0.0 { 0.0 } else { valor };
    let mut b = valor.to_be_bytes();
    if b[0] & 0x80 != 0 {
        for x in b.iter_mut() {
            *x ^= 0xFF;
        }
    } else {
        b[0] ^= 0x80;
    }
    b
}

/// Inversa de [`doble_ordenable`].
pub fn doble_desde_clave(clave: &[u8]) -> Option<f64> {
    let mut b: [u8; 8] = clave.get(..8)?.try_into().ok()?;
    if b[0] & 0x80 != 0 {
        b[0] ^= 0x80;
    } else {
        for x in b.iter_mut() {
            *x ^= 0xFF;
        }
    }
    Some(f64::from_be_bytes(b))
}

/// Entero ordenable de 4 bytes (lo que produce `BINTOC()`): big-endian con el
/// bit de signo invertido.
pub fn entero_ordenable(valor: i32) -> [u8; 4] {
    let mut b = valor.to_be_bytes();
    b[0] ^= 0x80;
    b
}

/// Clave de una fecha: su día juliano como doble ordenable. Una fecha vacía
/// se codifica como 0. PENDIENTE DE VERIFICAR la fecha vacía.
pub fn clave_fecha(f: Option<NaiveDate>) -> [u8; 8] {
    doble_ordenable(f.map_or(0.0, |f| juliano(f) as f64))
}

/// Clave de una fecha-hora: día juliano más la fracción del día.
/// EXPERIMENTAL: no verificado contra VFP.
pub fn clave_fecha_hora(f: Option<NaiveDateTime>) -> [u8; 8] {
    let valor = f.map_or(0.0, |f| {
        let ms =
            f.num_seconds_from_midnight() as f64 * 1000.0 + (f.nanosecond() / 1_000_000) as f64;
        juliano(f.date()) as f64 + ms / 86_400_000.0
    });
    doble_ordenable(valor)
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn el_orden_de_bytes_es_el_orden_numerico() {
        let valores = [
            f64::NEG_INFINITY,
            -1e300,
            -12345.5,
            -1.0,
            -0.001,
            0.0,
            0.001,
            1.0,
            2.0,
            10.0,
            12345.5,
            1e300,
            f64::INFINITY,
        ];
        let claves: Vec<[u8; 8]> = valores.iter().map(|&v| doble_ordenable(v)).collect();
        let mut ordenadas = claves.clone();
        ordenadas.sort();
        assert_eq!(claves, ordenadas);
        for &v in &valores {
            assert_eq!(doble_desde_clave(&doble_ordenable(v)), Some(v));
        }
        assert_eq!(doble_ordenable(-0.0), doble_ordenable(0.0));
    }

    #[test]
    fn enteros_ordenables() {
        let valores = [i32::MIN, -5, -1, 0, 1, 5, i32::MAX];
        let claves: Vec<_> = valores.iter().map(|&v| entero_ordenable(v)).collect();
        let mut ordenadas = claves.clone();
        ordenadas.sort();
        assert_eq!(claves, ordenadas);
        assert_eq!(entero_ordenable(1), [0x80, 0, 0, 1]);
    }

    #[test]
    fn juliano_conocido() {
        // 1970-01-01 es el día juliano 2440588.
        assert_eq!(
            juliano(NaiveDate::from_ymd_opt(1970, 1, 1).unwrap()),
            2_440_588
        );
    }
}
