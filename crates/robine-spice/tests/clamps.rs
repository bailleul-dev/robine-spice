//! A clamp's two diodes, from one node to two rails held by ideal sources,
//! see one voltage between them: they share one port, and the circuit
//! sounds as it does with a port each.

use robine_spice::{Circuit, Processor};

fn ac30() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../circuits/vox-ac30-top-boost.cir"
    );
    std::fs::read_to_string(path).unwrap()
}

/// Every control at the top of its travel: the amp driven hardest, where
/// its clamps conduct.
fn build(text: &str) -> Processor {
    let mut fx = Circuit::parse(text).unwrap().build(48_000.0).unwrap();
    let controls = fx.controls().len();
    for c in 0..controls {
        fx.set_control(c, 1.0);
    }
    fx.reset();
    fx
}

/// The same amp, each clamp rail fed through a micro-ohm: the rails are
/// then not held by ideal sources alone, and each diode keeps its port.
fn ac30_unmerged() -> String {
    let text = ac30();
    let before = (
        text.matches("Vhigh vcc top DC 2").count(),
        text.matches("Vlow bottom vee DC 2").count(),
    );
    assert_eq!(before, (1, 1), "the clamp of the netlist has changed");
    text.replace(
        "Vhigh vcc top DC 2",
        "Vhigh vcc topfeed DC 2\nRhighfeed topfeed top 1e-6",
    )
    .replace(
        "Vlow bottom vee DC 2",
        "Vlow bottomfeed vee DC 2\nRlowfeed bottomfeed bottom 1e-6",
    )
}

/// Bright and loud enough for the clamps to conduct, with a low burst.
fn signal() -> Vec<f32> {
    (0..48_000)
        .map(|n| {
            let t = n as f32 / 48_000.0;
            let bright = (std::f32::consts::TAU * 3_000.0 * t).sin();
            let low = (std::f32::consts::TAU * 82.0 * t).sin();
            2.0 * if t < 0.5 { bright } else { low }
        })
        .collect()
}

#[test]
fn a_clamp_s_two_diodes_share_one_port() {
    let merged = build(&ac30());
    let separate = build(&ac30_unmerged());
    assert_eq!(separate.nonlinear_port_count(), 24);
    assert_eq!(merged.nonlinear_port_count(), 21);
}

#[test]
fn the_amp_sounds_the_same_with_its_clamps_merged() {
    let input = signal();
    let play = |mut fx: Processor| {
        let mut out = vec![0.0; input.len()];
        fx.process(&input, &mut out);
        assert_eq!(fx.solver_stats().failures, 0);
        out
    };
    let merged = play(build(&ac30()));
    let separate = play(build(&ac30_unmerged()));
    let peak = separate.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let worst = merged
        .iter()
        .zip(&separate)
        .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    let db = 20.0 * (worst / peak).log10();
    println!("worst difference {db:.1} dB re the peak ({peak:.3})");
    assert!(db < -90.0, "{db:.1} dB");

    // And the clamps do clamp on this signal: without them the amp is
    // another amp, so the agreement above is not the agreement of two
    // circuits where nothing conducts.
    let unclamped = play(build(
        &ac30()
            .replace("Dhigh stage top opamp_clamp", "")
            .replace("Dlow bottom stage opamp_clamp", ""),
    ));
    let apart = unclamped
        .iter()
        .zip(&separate)
        .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    println!(
        "without the clamps: {:.1} dB",
        20.0 * (apart / peak).log10()
    );
    assert!(apart > 0.01 * peak);
}

#[test]
#[ignore = "timed in a release build"]
fn timing_with_the_clamps_merged() {
    let input = signal();
    let (merged, separate) = (build(&ac30()), build(&ac30_unmerged()));
    let time = |fx: &Processor| {
        let mut fx = fx.clone();
        let mut out = vec![0.0; input.len()];
        let began = std::time::Instant::now();
        fx.process(&input, &mut out);
        began.elapsed().as_secs_f64() * 1e9 / input.len() as f64
    };
    let (mut a, mut b) = (f64::MAX, f64::MAX);
    for _ in 0..5 {
        a = a.min(time(&merged));
        b = b.min(time(&separate));
    }
    println!(
        "21 ports: {a:.0} ns/sample, 24 ports: {b:.0} ns/sample, {:.0}% less",
        100.0 * (1.0 - a / b)
    );
}
