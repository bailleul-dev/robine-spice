//! Deterministic test signals, defined in continuous time so that the same
//! signal can be sampled at any rate.

use std::f64::consts::TAU;

/// A guitar-like band-limited signal: three partials under an envelope that
/// rises from silence to `peak` volts over `duration` seconds.
pub fn chord(t: f64, duration: f64, peak: f64) -> f64 {
    let envelope = (t / duration).clamp(0.0, 1.0);
    let partials = 0.5 * (TAU * 110.0 * t).sin()
        + 0.3 * (TAU * 523.25 * t).sin()
        + 0.2 * (TAU * 2217.5 * t).sin();
    peak * envelope * partials
}

pub fn sample(rate: f64, seconds: f64, peak: f64) -> Vec<f64> {
    let n = (rate * seconds).round() as usize;
    (0..n)
        .map(|k| chord(k as f64 / rate, seconds, peak))
        .collect()
}
