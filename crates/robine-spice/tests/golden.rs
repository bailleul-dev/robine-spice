//! The reference circuits against ngspice.
//!
//! The fixtures hold a test signal and what ngspice returns for the same
//! flattened circuit (`make spice-golden` in robine-wavelab; ngspice 46, the
//! 5E3 ngspice 47, see its test). ngspice solves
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
    // Measured at -68.9 dB, 1.5e-3 V (the Drive at half rotation is 90 % of
    // its antilog track since the A/C taper is the datasheet's, more gain
    // than the 73 % of LiveSPICE's curve, which measured -73.7 dB).
    let (db, worst) = error_against_ngspice("mxr-distortion-plus");
    assert!(db < -67.0 && worst < 2.2e-3, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn big_muff_pi_matches_ngspice() {
    // The NYC Tone Wicker board. Measured at -72.5 dB, 2.2e-4 V.
    let (db, worst) = error_against_ngspice("big-muff-pi");
    assert!(db < -70.0 && worst < 4e-4, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn pro_co_rat_matches_ngspice() {
    // Op-amp macro-model, diode pair and a JFET buffer. Measured at
    // -56.9 dB, 5.4e-4 V, its three audio pots at half rotation (10 % of
    // the track; -62.7 dB at the 27 % of LiveSPICE's curve).
    let (db, worst) = error_against_ngspice("pro-co-rat");
    assert!(db < -55.0 && worst < 1e-3, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn marshall_jcm800_preamp_matches_ngspice() {
    // Four triodes; the output swings tens of volts. Measured at -60.4 dB,
    // 6.4e-2 V.
    let (db, worst) = error_against_ngspice("marshall-jcm800-2203-preamp");
    assert!(db < -59.0 && worst < 0.08, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn fender_5e3_matches_ngspice() {
    // Triodes, pentodes, inductors and a centre-tapped transformer, driven
    // into power-stage clipping. Measured at -58.6 dB, 0.64 V of a 60 V
    // swing.
    //
    // The reference is ngspice 47 with `.options cshunt=1e-15` (1 fF from
    // every node to ground), at reltol 1e-4 by trap. Without it ngspice 47
    // stops at once ("timestep too small" at a 6V6 plate) at every tolerance
    // and by trap and gear, even with no input: each plate is nearly a
    // current source feeding a 48 mH leakage inductance with nothing across
    // it, so its voltage is L di/dt of a current the tube fixes, and the
    // round-off in that current (1e-11 A of 44 mA) becomes volts as the step
    // shrinks. 1 fF per node moves this crate's output by -71 dB (0.13 V);
    // ngspice's own output moves by -66 dB from 100 fF to 1 fF, -20 dB a
    // decade; its trap and gear agree to -93 dB.
    let (db, worst) = error_against_ngspice("fender-5e3");
    assert!(db < -57.0 && worst < 0.9, "{db:.1} dB, {worst:.2e} V");
}

#[test]
fn robine_mosfet_overdrive_matches_ngspice() {
    // Three level 1 MOSFETs, two of them clipping through their channel and
    // their body diode. Its capacitors are large, so there is next to no
    // discretisation error to see: measured at -118.5 dB, 2.1e-6 V.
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
