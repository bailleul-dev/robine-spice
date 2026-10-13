//! Running the circuit above the host's sample rate.
//!
//! A circuit that clips makes harmonics above half the sample rate, which
//! fold back as aliasing. The cure is to run it faster and filter on the
//! way back: here a cascade of up to three doublings, each a linear-phase
//! half-band filter on the way up and the same one on the way down.
//!
//! The filters cost a whole number of host samples of delay, which the host
//! is told about. Everything is allocated when built; a sample then costs
//! no allocation.

use std::f64::consts::PI;

/// The rates the circuit can run at, as multiples of the host's.
pub const FACTORS: [u32; 4] = [1, 2, 4, 8];

/// Half length and stopband depth (dB) of each doubling's filter, the one
/// next to the host rate first. The first has the narrow transition: it
/// keeps 20 kHz and stops what would fold below it at a host rate of
/// 48 kHz. The next ones have an octave or more to fall in.
const DESIGNS: [(usize, f64); 3] = [(37, 96.0), (13, 106.0), (9, 106.0)];

/// The nearest allowed factor at or below `factor`.
pub fn nearest_factor(factor: u32) -> u32 {
    FACTORS
        .iter()
        .copied()
        .rev()
        .find(|&f| f <= factor)
        .unwrap_or(1)
}

/// Zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..60 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

/// The odd taps `h[2i - m]`, `i = 0..=m`, of a Kaiser-windowed half-band
/// low-pass of half length `m` (odd). Its even taps are zero except the
/// centre one, which is one half. The odd taps sum to one half, so that
/// both phases have unit gain at DC.
fn half_band(m: usize, attenuation_db: f64) -> Vec<f64> {
    let beta = 0.1102 * (attenuation_db - 8.7);
    let mut taps: Vec<f64> = (0..=m)
        .map(|i| {
            let n = 2.0 * i as f64 - m as f64;
            let window = bessel_i0(beta * (1.0 - (n / (m as f64 + 1.0)).powi(2)).sqrt());
            (PI * n / 2.0).sin() / (PI * n) * window
        })
        .collect();
    let sum: f64 = taps.iter().sum();
    for tap in &mut taps {
        *tap *= 0.5 / sum;
    }
    taps
}

/// One doubling of the rate, and the halving that undoes it.
#[derive(Debug, Clone)]
struct Stage {
    m: usize,
    taps: Vec<f64>,
    /// Extra delay on the way down, in samples of the higher rate, that
    /// makes the stage's delay a whole number of host samples.
    hold: usize,
    /// Past input samples, newest at `up_at`.
    up: Vec<f64>,
    up_at: usize,
    /// Past samples of the higher rate, newest at `down_at`.
    down: Vec<f64>,
    down_at: usize,
}

impl Stage {
    /// The doubling `level` steps above the host rate (0 is the first).
    fn new(level: usize) -> Stage {
        let (m, attenuation) = DESIGNS[level];
        // Up and down delay the signal by `2 m + hold - 1` samples of this
        // stage's higher rate, which runs `2^(level + 1)` times the host's.
        let step = 2usize << level;
        let hold = (step - (2 * m - 1) % step) % step;
        Stage {
            m,
            taps: half_band(m, attenuation),
            hold,
            up: vec![0.0; (m + 1).next_power_of_two()],
            up_at: 0,
            down: vec![0.0; (2 * m + hold + 2).next_power_of_two()],
            down_at: 0,
        }
    }

    fn reset(&mut self) {
        self.up.fill(0.0);
        self.down.fill(0.0);
    }

    /// Delay of the round trip, in host samples.
    fn latency(&self, level: usize) -> usize {
        (2 * self.m + self.hold - 1) / (2 << level)
    }

    /// One sample in, two out at twice the rate.
    #[inline]
    fn rise(&mut self, x: f64) -> (f64, f64) {
        let mask = self.up.len() - 1;
        self.up_at = (self.up_at + 1) & mask;
        self.up[self.up_at] = x;
        let back = |k: usize| self.up[self.up_at.wrapping_sub(k) & mask];
        let between: f64 = self
            .taps
            .iter()
            .enumerate()
            .map(|(i, tap)| tap * back(i))
            .sum();
        (2.0 * between, back(self.m / 2))
    }

    /// Two samples in, one out at half the rate.
    #[inline]
    fn fall(&mut self, a: f64, b: f64) -> f64 {
        let mask = self.down.len() - 1;
        self.down[(self.down_at + 1) & mask] = a;
        self.down_at = (self.down_at + 2) & mask;
        self.down[self.down_at] = b;
        let from = self.down_at.wrapping_sub(self.hold);
        let back = |k: usize| self.down[from.wrapping_sub(k) & mask];
        let around: f64 = self
            .taps
            .iter()
            .enumerate()
            .map(|(i, tap)| tap * back(2 * i))
            .sum();
        0.5 * back(self.m) + around
    }
}

/// Runs a per-sample process at a multiple of the rate it is called at.
#[derive(Debug, Clone)]
pub struct Oversampler {
    stages: Vec<Stage>,
}

impl Oversampler {
    /// `factor` is 1, 2, 4 or 8; anything else is taken down to the nearest.
    pub fn new(factor: u32) -> Oversampler {
        let doublings = nearest_factor(factor).trailing_zeros() as usize;
        Oversampler {
            stages: (0..doublings).map(Stage::new).collect(),
        }
    }

    pub fn factor(&self) -> u32 {
        1 << self.stages.len()
    }

    /// Delay added to the signal, in samples of the rate `process` is
    /// called at.
    pub fn latency(&self) -> u32 {
        self.stages
            .iter()
            .enumerate()
            .map(|(level, stage)| stage.latency(level))
            .sum::<usize>() as u32
    }

    pub fn reset(&mut self) {
        self.stages.iter_mut().for_each(Stage::reset);
    }

    /// One sample through `inner`, which is called `factor` times.
    #[inline]
    pub fn process(&mut self, x: f32, inner: &mut impl FnMut(f32) -> f32) -> f32 {
        Self::run(&mut self.stages, f64::from(x), inner) as f32
    }

    fn run(stages: &mut [Stage], x: f64, inner: &mut impl FnMut(f32) -> f32) -> f64 {
        let Some((stage, above)) = stages.split_first_mut() else {
            let y = inner(x as f32);
            // A circuit that went wrong must not stay in the filters.
            return if y.is_finite() { f64::from(y) } else { 0.0 };
        };
        let (a, b) = stage.rise(x);
        let a = Self::run(above, a, inner);
        let b = Self::run(above, b, inner);
        stage.fall(a, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    /// Gain in dB of the half-band of half length `m` at `frequency`, in
    /// cycles per sample of the higher rate.
    fn response_db(m: usize, attenuation: f64, frequency: f64) -> f64 {
        let taps = half_band(m, attenuation);
        // Symmetric around its centre, so the response is real.
        let odd: f64 = taps
            .iter()
            .enumerate()
            .map(|(i, tap)| tap * (TAU * frequency * (2.0 * i as f64 - m as f64)).cos())
            .sum();
        20.0 * (0.5 + odd).abs().log10()
    }

    #[test]
    fn the_filters_keep_the_audio_band_and_stop_what_folds_into_it() {
        // In cycles per sample of each stage's higher rate, for a host at
        // 48 kHz: the band to keep, then where the stopband must start.
        let bands = [
            (20.0 / 96.0, 28.0 / 96.0),
            (24.0 / 192.0, 72.0 / 192.0),
            (24.0 / 384.0, 168.0 / 384.0),
        ];
        for (&(m, attenuation), (pass, stop)) in DESIGNS.iter().zip(bands) {
            for k in 0..=50 {
                let f = pass * f64::from(k) / 50.0;
                let gain = response_db(m, attenuation, f);
                assert!(gain.abs() < 0.01, "m={m}: {gain} dB at {f}");
                let f = stop + (0.5 - stop) * f64::from(k) / 50.0;
                let gain = response_db(m, attenuation, f);
                assert!(gain < -90.0, "m={m}: {gain} dB at {f}");
            }
        }
    }

    #[test]
    fn a_signal_comes_back_unchanged_and_late_by_the_latency() {
        assert_eq!(Oversampler::new(1).latency(), 0);
        for factor in [1, 2, 4, 8] {
            let mut over = Oversampler::new(factor);
            assert_eq!(over.factor(), factor);
            let latency = over.latency() as usize;
            let mut calls = 0;
            // 1 kHz and 15 kHz at 48 kHz, through a process that does nothing.
            let tone = |n: f64| {
                0.5 * (TAU * 1_000.0 * n / 48_000.0).sin()
                    + 0.3 * (TAU * 15_000.0 * n / 48_000.0).sin()
            };
            for n in 0..2_000usize {
                let y = over.process(tone(n as f64) as f32, &mut |u| {
                    calls += 1;
                    u
                });
                if n > 200 {
                    let want = tone((n - latency) as f64);
                    assert!(
                        (f64::from(y) - want).abs() < 1e-3,
                        "{factor}x, sample {n}: {y} vs {want}"
                    );
                }
            }
            assert_eq!(calls, 2_000 * factor as usize);
        }
        assert_eq!(Oversampler::new(3).factor(), 2);
        assert_eq!(Oversampler::new(0).factor(), 1);
        assert_eq!(Oversampler::new(64).factor(), 8);
    }

    /// Level in dB of the `frequency` component of `signal` at 48 kHz.
    fn level_db(signal: &[f64], frequency: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, y) in signal.iter().enumerate() {
            // A Hann window keeps the other components out of the bin.
            let window = 0.5 - 0.5 * (TAU * n as f64 / signal.len() as f64).cos();
            let phase = TAU * frequency * n as f64 / 48_000.0;
            re += y * window * phase.cos();
            im += y * window * phase.sin();
        }
        20.0 * (4.0 * (re * re + im * im).sqrt() / signal.len() as f64).log10()
    }

    #[test]
    fn oversampling_takes_the_aliasing_of_a_hard_clipper_away() {
        // A 5 kHz tone clipped hard: its ninth harmonic, 45 kHz, folds to
        // 3 kHz at 48 kHz, and its eleventh to 7 kHz.
        let folded = |factor: u32| {
            let mut over = Oversampler::new(factor);
            let out: Vec<f64> = (0..9_600)
                .map(|n| {
                    let x = (TAU * 5_000.0 * f64::from(n) / 48_000.0).sin() as f32;
                    f64::from(over.process(x, &mut |u| (4.0 * u).clamp(-1.0, 1.0)))
                })
                .collect();
            let steady = &out[4_800..];
            (level_db(steady, 3_000.0), level_db(steady, 5_000.0))
        };
        let (alias_1x, tone_1x) = folded(1);
        let (alias_8x, tone_8x) = folded(8);
        assert!(alias_1x > -30.0, "{alias_1x}");
        assert!(alias_8x < alias_1x - 20.0, "{alias_8x} vs {alias_1x}");
        assert!((tone_1x - tone_8x).abs() < 0.5, "{tone_1x} vs {tone_8x}");
    }

    #[test]
    fn a_process_that_fails_does_not_stay_in_the_filters() {
        let mut over = Oversampler::new(4);
        over.process(1.0, &mut |_| f32::NAN);
        for _ in 0..200 {
            assert!(over.process(0.0, &mut |u| u).is_finite());
        }
        over.reset();
        assert_eq!(over.process(0.0, &mut |u| u), 0.0);
    }
}
