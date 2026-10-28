//! The reference circuits against ngspice.
//!
//! The fixtures hold a test signal and what ngspice 46 returns for the same
//! flattened circuit (`make spice-golden` in robine-wavelab). ngspice solves
//! with a much finer time step, so the difference is this crate's
//! discretisation error at the fixture's 192 kHz: it must stay where it was
//! measured when the fixtures were made.

use robine_spice::Circuit;
use std::path::PathBuf;

const RATE: f64 = 192_000.0;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_f32(name: &str) -> Vec<f32> {
    let path = root().join("tests/fixtures").join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

/// RMS error relative to the reference's AC content, in dB, and the largest
/// sample error in volts.
fn error_against_ngspice(name: &str) -> (f64, f64) {
    let circuit = Circuit::read(root().join("../../circuits").join(format!("{name}.cir"))).unwrap();
    assert!(circuit.warnings().is_empty(), "{:?}", circuit.warnings());
    let input = read_f32(&format!("{name}.in.f32"));
    let reference = read_f32(&format!("{name}.ngspice.f32"));
    assert_eq!(input.len(), reference.len());

    let mut processor = circuit.build(RATE).unwrap();
    let mut output = vec![0.0f32; input.len()];
    processor.process(&input, &mut output);
    assert_eq!(processor.solver_stats().failures, 0);

    let n = reference.len() as f64;
    let mean = reference.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let (mut signal, mut error, mut worst) = (0.0f64, 0.0f64, 0.0f64);
    for (&ours, &theirs) in output.iter().zip(&reference) {
        let d = f64::from(ours) - f64::from(theirs);
        signal += (f64::from(theirs) - mean).powi(2);
        error += d * d;
        worst = worst.max(d.abs());
    }
    assert!(signal / n > 1e-4, "{name}: the reference is silent");
    (10.0 * (error / signal).log10(), worst)
}

#[test]
fn mxr_distortion_plus_matches_ngspice() {
    // Measured at -73.7 dB, 2.5e-4 V.
    let (db, worst) = error_against_ngspice("mxr-distortion-plus");
    assert!(db < -72.0 && worst < 4e-4, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn big_muff_pi_matches_ngspice() {
    // The NYC Tone Wicker board. Measured at -68.9 dB, 1.0e-3 V.
    let (db, worst) = error_against_ngspice("big-muff-pi");
    assert!(db < -66.0 && worst < 2e-3, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn pro_co_rat_matches_ngspice() {
    // Op-amp macro-model, diode pair and a JFET buffer. Measured at
    // -62.7 dB, 1.1e-3 V.
    let (db, worst) = error_against_ngspice("pro-co-rat");
    assert!(db < -61.0 && worst < 2e-3, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn marshall_jcm800_preamp_matches_ngspice() {
    // Four triodes; the output swings tens of volts. Measured at -62.9 dB,
    // 7.5e-2 V.
    let (db, worst) = error_against_ngspice("marshall-jcm800-2203-preamp");
    assert!(db < -61.0 && worst < 0.12, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn fender_5e3_matches_ngspice() {
    // Triodes, pentodes, inductors and a centre-tapped transformer, driven
    // into power-stage clipping. Measured at -52.8 dB, 1.4 V of a 60 V swing.
    let (db, worst) = error_against_ngspice("fender-5e3");
    assert!(db < -51.0 && worst < 2.2, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn robine_mosfet_overdrive_matches_ngspice() {
    // Three level 1 MOSFETs, two of them clipping through their channel and
    // their body diode. Its capacitors are large, so there is next to no
    // discretisation error to see: measured at -116.3 dB, 1.6e-6 V.
    let (db, worst) = error_against_ngspice("robine-mosfet-overdrive");
    assert!(db < -100.0 && worst < 1e-5, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn robine_treble_booster_matches_ngspice() {
    // A transistor with its junction capacitances, its stored charge and
    // its Early voltage. Measured at -67.3 dB, 9.8e-4 V.
    let (db, worst) = error_against_ngspice("robine-treble-booster");
    assert!(db < -66.0 && worst < 1.5e-3, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn klon_centaur_matches_ngspice() {
    // Four op-amp macro-models, a germanium pair and a ganged control, the
    // input loud enough to clip. Measured at -76.7 dB, 2.9e-4 V.
    let (db, worst) = error_against_ngspice("klon-centaur");
    assert!(db < -75.0 && worst < 4.5e-4, "{db:.1} dB, {worst:.2e} V");
}
