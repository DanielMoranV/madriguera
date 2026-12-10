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
//! Las fechas-hora se comprobaron contra claves reales de VFP; quedan
//! PENDIENTES DE VERIFICAR las fechas y los enteros `I`. El comando `validar-indice` lo comprueba sobre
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

/// Clave de una fecha-hora, como la calcula VFP 9.
///
/// VFP redondea la hora al segundo (guarda a menudo `xx.999` ms) y luego
/// **multiplica** los segundos totales por `1/86400` en lugar de dividir:
/// `(J·86400 + s) × (1/86400)`. Ese producto difiere a veces en un ULP de
/// `J + s/86400`. Comprobado con las 226.057 claves de los cuatro tags `T` de
/// Sisclin y Sislab (`docs/LECCIONES.md`, 20e).
pub fn clave_fecha_hora(f: Option<NaiveDateTime>) -> [u8; 8] {
    doble_ordenable(f.map_or(0.0, valor_fecha_hora_vfp))
}

/// `double` con el que VFP indexa una fecha-hora (ver [`clave_fecha_hora`]).
pub fn valor_fecha_hora_vfp(f: NaiveDateTime) -> f64 {
    let ms =
        i64::from(f.num_seconds_from_midnight()) * 1000 + i64::from(f.nanosecond() / 1_000_000);
    // Segundos desde el día juliano 0: exactos en un f64 (< 2^53).
    let segundos = juliano(f.date()) * 86_400 + (ms + 500) / 1000;
    segundos as f64 * (1.0 / 86_400.0)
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

    /// Claves reales de VFP 9 (tags FHF_DV, FH_TUR, FEC_OPE).
    #[test]
    fn fecha_hora_como_vfp() {
        let t = |j: i64, ms: i64| {
            let f = NaiveDate::from_num_days_from_ce_opt((j - 1_721_425) as i32)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap()
                + chrono::Duration::milliseconds(ms);
            clave_fecha_hora(Some(f))
        };
        let h = |s: &str| -> [u8; 8] {
            let v: Vec<u8> = s
                .split(' ')
                .map(|x| u8::from_str_radix(x, 16).unwrap())
                .collect();
            v.try_into().unwrap()
        };
        // Un ULP por debajo del double más cercano.
        assert_eq!(t(2_457_391, 85_492_000), h("C1 42 BF 97 FE A7 A1 F1"));
        assert_eq!(t(2_457_450, 79_878_000), h("C1 42 BF B5 76 56 78 9A"));
        // El double más cercano.
        assert_eq!(
            doble_desde_clave(&t(2_457_475, 86_340_000)),
            Some(2_457_475.0 + 86_340.0 / 86_400.0)
        );
        // xx.999 ms se indexa como el segundo siguiente.
        assert_eq!(t(2_461_385, 30_614_999), t(2_461_385, 30_615_000));
        assert_eq!(clave_fecha_hora(None), doble_ordenable(0.0));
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
