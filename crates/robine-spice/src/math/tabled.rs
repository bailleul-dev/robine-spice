//! See the [module above](super). Each function hands whatever is not its
//! ordinary case (not a number, an infinity, a result that overflows or is
//! subnormal) to the standard library.

use super::tables::{EXP2, LOG};

/// `ln 2` in two parts, the first short enough that a small whole number of
/// it is exact.
const LN2_HI: f64 = f64::from_bits(0x3fe6_2e42_fee0_0000);
const LN2_LO: f64 = f64::from_bits(0x3dea_39ef_3579_3c76);
/// Added to a number below `2^31` in size, rounds it to a whole one, which
/// is then in the low bits.
const ROUND: f64 = 6_755_399_441_055_744.0;
/// Past this, either way, the result is not an ordinary number.
const EXP_LIMIT: f64 = 708.0;
/// Where the table of logarithms starts: a little under `0.7`.
const OFFSET: u64 = 0x3fe6_0000_0000_0000;
/// Within this of one the logarithm is taken from its own series, which
/// keeps its relative precision where it goes to zero.
const NEAR_ONE: f64 = 1.0 / 32.0;

/// `e^x`.
#[inline]
pub(crate) fn exp(x: f64) -> f64 {
    // Not `>=`: a NaN goes out too.
    if x.abs().partial_cmp(&EXP_LIMIT) != Some(std::cmp::Ordering::Less) {
        return x.exp();
    }
    let rounded = x * (64.0 / std::f64::consts::LN_2) + ROUND;
    let n = rounded.to_bits() as u32 as i32;
    let k = rounded - ROUND;
    let r = (x - k * (LN2_HI / 64.0)) - k * (LN2_LO / 64.0);
    let table = EXP2[(n & 63) as usize];
    let scale = f64::from_bits(table.wrapping_add((i64::from(n >> 6) << 52) as u64));
    let r2 = r * r;
    let poly = r + r2 * ((0.5 + r * (1.0 / 6.0)) + r2 * (1.0 / 24.0 + r * (1.0 / 120.0)));
    scale + scale * poly
}

/// `ln(1 + x)` for `x` within [`NEAR_ONE`] of zero: `2 artanh(x / (2 + x))`.
#[inline]
fn near_one(x: f64) -> f64 {
    let s = x / (2.0 + x);
    let z = s * s;
    let tail = z * (2.0 / 3.0 + z * (2.0 / 5.0 + z * (2.0 / 7.0 + z * (2.0 / 9.0))));
    2.0 * s + s * tail
}

/// `ln x`.
#[inline]
pub(crate) fn ln(x: f64) -> f64 {
    let bits = x.to_bits();
    // Zero, a negative, a subnormal, an infinity or a NaN.
    if bits.wrapping_sub(0x0010_0000_0000_0000) >= 0x7fe0_0000_0000_0000 {
        return x.ln();
    }
    if (x - 1.0).abs() < NEAR_ONE {
        return near_one(x - 1.0);
    }
    let from = bits.wrapping_sub(OFFSET);
    let (inverse, log) = LOG[((from >> 45) & 127) as usize];
    let k = ((from as i64) >> 52) as f64;
    let z = f64::from_bits(bits.wrapping_sub(from & 0xfff0_0000_0000_0000));
    let r = z * f64::from_bits(inverse) - 1.0;
    let r2 = r * r;
    let poly = r2 * ((-0.5 + r * (1.0 / 3.0)) + r2 * ((-0.25 + r * 0.2) - r2 * (1.0 / 6.0)));
    (k * LN2_HI + f64::from_bits(log)) + (r + (poly + k * LN2_LO))
}

/// `ln(1 + x)`.
#[inline]
pub(crate) fn ln_1p(x: f64) -> f64 {
    if x.abs() < NEAR_ONE {
        return near_one(x);
    }
    let u = 1.0 + x;
    if !(u > 0.0 && u < f64::MAX) {
        return x.ln_1p();
    }
    // What the sum rounded away, put back to first order.
    ln(u) + (x - (u - 1.0)) / u
}

/// `x^p` for a positive `x`.
#[inline]
pub(crate) fn pow(x: f64, p: f64) -> f64 {
    exp(p * ln(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spread of numbers between `low` and `high`.
    fn spread(low: f64, high: f64) -> impl Iterator<Item = f64> {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        (0..200_000).map(move |_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            low + (high - low) * ((seed >> 11) as f64 / (1u64 << 53) as f64)
        })
    }

    fn close(got: f64, want: f64, tolerance: f64, at: f64) {
        assert!(
            (got - want).abs() <= tolerance * want.abs(),
            "at {at:e}: {got:e} for {want:e}"
        );
    }

    #[test]
    fn the_exponential_is_the_standard_one() {
        for x in spread(-700.0, 700.0).chain(spread(-40.0, 40.0)) {
            close(exp(x), x.exp(), 5e-16, x);
        }
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(exp(-1000.0), 0.0);
        assert_eq!(exp(1000.0), f64::INFINITY);
        assert_eq!(exp(f64::NEG_INFINITY), 0.0);
        assert!(exp(f64::NAN).is_nan());
        assert_eq!(exp(-720.0), (-720.0f64).exp());
    }

    #[test]
    fn the_logarithms_are_the_standard_ones() {
        // Every order of size, and close about one.
        for t in spread(-300.0, 300.0) {
            let x = 10f64.powf(t);
            close(ln(x), x.ln(), 5e-15, x);
            close(ln_1p(x), x.ln_1p(), 5e-15, x);
        }
        for x in spread(0.5, 2.0).chain(spread(0.96, 1.04)) {
            close(ln(x), x.ln(), 5e-15, x);
        }
        for x in spread(-0.9, 1.0).chain(spread(-1e-9, 1e-9)) {
            close(ln_1p(x), x.ln_1p(), 5e-15, x);
        }
        assert_eq!(ln(1.0), 0.0);
        assert_eq!(ln(0.0), f64::NEG_INFINITY);
        assert!(ln(-1.0).is_nan() && ln(f64::NAN).is_nan());
        assert_eq!(ln(f64::INFINITY), f64::INFINITY);
        assert_eq!(ln(5e-320), (5e-320f64).ln());
        assert_eq!(ln_1p(-1.0), f64::NEG_INFINITY);
        assert_eq!(ln_1p(1e-300), 1e-300);
    }

    #[test]
    fn the_power_is_the_standard_one() {
        // The valve laws' exponents, over every voltage they meet.
        for p in [1.2, 1.35, 1.4, 1.5] {
            for t in spread(-30.0, 3.0) {
                let x = 10f64.powf(t);
                close(pow(x, p), x.powf(p), 5e-14, x);
            }
            for x in spread(0.0, 20.0) {
                close(pow(x, p), x.powf(p), 2e-15, x);
            }
        }
    }
}
