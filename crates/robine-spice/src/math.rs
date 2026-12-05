//! The exponential, the logarithm and the power the valve laws take at every
//! Newton step.
//!
//! A computer's `libm` does them in a few nanoseconds. WebAssembly has none:
//! `powf` is there the portable one, in software and without a fused
//! multiply-add, and measured a third and more of the whole solver. There the
//! laws take the ones below, table and short polynomial: the exponential to
//! the last place, the logarithms within `5e-15` and the power within
//! `5e-14` of the standard ones, relatively. Everywhere else they take the
//! standard library's, and their sound is untouched.

#[cfg(any(target_arch = "wasm32", test))]
mod tabled;
#[cfg(any(target_arch = "wasm32", test))]
mod tables;

#[cfg(target_arch = "wasm32")]
pub(crate) use tabled::{exp, ln_1p, pow};

#[cfg(not(target_arch = "wasm32"))]
mod standard {
    #[inline(always)]
    pub(crate) fn exp(x: f64) -> f64 {
        x.exp()
    }
    /// `ln(1 + x)`.
    #[inline(always)]
    pub(crate) fn ln_1p(x: f64) -> f64 {
        x.ln_1p()
    }
    /// `x^p` for a positive `x`.
    #[inline(always)]
    pub(crate) fn pow(x: f64, p: f64) -> f64 {
        x.powf(p)
    }
}
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use standard::{exp, ln_1p, pow};
