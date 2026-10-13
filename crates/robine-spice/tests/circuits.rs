//! Small circuits with known answers: closed-form steady states, the exact
//! recurrence the trapezoidal rule must produce, and invariants of the
//! processor (block independence, reset, control moves).

use robine_spice::{Circuit, Error, Guitar, Integration, Processor, Source};
use std::f64::consts::{PI, TAU};

const RATE: f64 = 48_000.0;

fn build(netlist: &str) -> Processor {
    Circuit::parse(netlist)
        .unwrap_or_else(|e| panic!("{e}\n{netlist}"))
        .build(RATE)
        .unwrap_or_else(|e| panic!("{e}\n{netlist}"))
}

fn sine(frequency: f64, amplitude: f64, samples: usize) -> Vec<f32> {
    (0..samples)
        .map(|n| (amplitude * (TAU * frequency * n as f64 / RATE).sin()) as f32)
        .collect()
}

fn run(p: &mut Processor, input: &[f32]) -> Vec<f32> {
    let mut output = vec![0.0; input.len()];
    p.process(input, &mut output);
    output
}

/// Amplitude of the `frequency` component over the last `tail` samples
/// (which must span a whole number of periods).
fn steady_amplitude(output: &[f32], tail: usize, frequency: f64) -> f64 {
    let start = output.len() - tail;
    let (mut re, mut im) = (0.0, 0.0);
    for (n, &y) in output.iter().enumerate().skip(start) {
        let phase = TAU * frequency * n as f64 / RATE;
        re += f64::from(y) * phase.cos();
        im += f64::from(y) * phase.sin();
    }
    2.0 * (re * re + im * im).sqrt() / tail as f64
}

/// Peak of the last `tail` samples.
fn steady_peak(output: &[f32], tail: usize) -> f64 {
    output[output.len() - tail..]
        .iter()
        .fold(0.0f64, |m, v| m.max(f64::from(v.abs())))
}

#[test]
fn resistive_divider() {
    let mut p = build("divider\nVin in 0\nR1 in out 9k\nR2 out 0 1k\n");
    assert_eq!(p.state_count(), 0);
    assert_eq!(p.nonlinear_port_count(), 0);
    for x in [-2.0f32, 0.0, 0.25, 1.0] {
        assert!((p.process_sample(x) - 0.1 * x).abs() < 1e-7);
    }
}

#[test]
fn rc_lowpass_is_the_bilinear_transform_of_the_analog_filter() {
    let (r, c) = (10e3, 10e-9);
    let mut p = build("rc\nVin in 0\nR1 in out 10k\nC1 out 0 10n\n");
    let input = sine(1_000.0, 1.0, 2_000);
    let output = run(&mut p, &input);
    // H(s) = 1 / (1 + sRC) with s = 2 fs (1 - z^-1) / (1 + z^-1).
    let k = 2.0 * r * c * RATE;
    let (mut x1, mut y1) = (0.0f64, 0.0f64);
    for (n, (&x, &y)) in input.iter().zip(&output).enumerate() {
        let want = (f64::from(x) + x1 - (1.0 - k) * y1) / (1.0 + k);
        assert!(
            (f64::from(y) - want).abs() < 1e-6,
            "sample {n}: {y} vs {want}"
        );
        (x1, y1) = (f64::from(x), want);
    }
}

#[test]
fn rlc_resonance_matches_the_warped_analog_response() {
    // Series R-L into C: H(s) = 1 / (1 + sRC + s^2 LC), f0 = 5.03 kHz, Q = 2.
    let (r, l, c) = (158.1, 10e-3, 100e-9);
    let mut p = build("rlc\nVin in 0\nR1 in a 158.1\nL1 a out 10m\nC1 out 0 100n\n");
    assert_eq!(p.state_count(), 2);
    for frequency in [500.0, 4_000.0, 5_000.0, 9_000.0] {
        p.reset();
        let output = run(&mut p, &sine(frequency, 1.0, 9_600));
        let w = 2.0 * RATE * (PI * frequency / RATE).tan();
        let (re, im) = (1.0 - w * w * l * c, w * r * c);
        let want = 1.0 / (re * re + im * im).sqrt();
        let got = steady_amplitude(&output, 960, frequency);
        assert!(
            (got - want).abs() < 2e-3 * want,
            "{frequency} Hz: {got} vs {want}"
        );
    }
}

#[test]
fn diode_operating_point_satisfies_its_equation() {
    let mut p = build(
        "diode\nVin in 0\nVcc vcc 0 5\nR1 vcc out 1k\nRin in out 1Meg\nD1 out 0 d\n.model d D(IS=1e-12 N=1.5)\n",
    );
    let v = f64::from(p.process_sample(0.0));
    let vt = 1.380649e-23 * 300.15 / 1.602176634e-19;
    let through_diode = 1e-12 * ((v / (1.5 * vt)).exp() - 1.0) + 1e-12 * v;
    let supplied = (5.0 - v) / 1e3 - v / 1e6;
    assert!(v > 0.5 && v < 1.0, "{v}");
    assert!(
        (through_diode - supplied).abs() < 1e-8,
        "{through_diode} vs {supplied}"
    );
}

#[test]
fn controlled_and_current_sources() {
    let mut vcvs = build("e\nVin in 0\nRin in 0 1k\nE1 out 0 in 0 10\nRl out 0 1k\n");
    assert!((vcvs.process_sample(0.3) - 3.0).abs() < 1e-6);

    // 2 mS into 1 kOhm, flowing from ground into `out`: gain +2.
    let mut vccs = build("g\nVin in 0\nRin in 0 1k\nG1 0 out in 0 2m\nRl out 0 1k\n");
    assert!((vccs.process_sample(0.3) - 0.6).abs() < 1e-6);

    let mut isrc = build("i\nVin in 0\nRin in 0 1k\nI1 0 out 1m\nRl out 0 1k\n");
    assert!((isrc.process_sample(0.0) - 1.0).abs() < 1e-6);
}

#[test]
fn ideal_transformer_reflects_its_load() {
    // 1:4 step-up built from a sensed current and two controlled sources.
    // A 1.6 kOhm load looks like 100 Ohm from the primary, so the 100 Ohm
    // source resistance halves the input, and the secondary shows 4x that.
    let mut p = build(
        "transformer\n\
         Vin in 0\n\
         Rs in pri 100\n\
         Vsense out mid 0\n\
         Esec mid 0 pri 0 4\n\
         Fpri pri 0 Vsense -4\n\
         Rload out 0 1.6k\n",
    );
    assert!((p.process_sample(1.0) - 2.0).abs() < 1e-6);
    assert!((p.process_sample(-0.5) + 1.0).abs() < 1e-6);
}

#[test]
fn jfet_source_follower_and_common_source_stage() {
    // Self-biased common source: id solves id = beta (-id Rs - vto)^2.
    let mut p = build(
        "jfet\n\
         Vin in 0\n\
         Rg in g 1Meg\n\
         J1 d g s j\n\
         Rs s 0 1k\n\
         Rd vdd d 4.7k\n\
         Vdd vdd 0 18\n\
         .model j NJF(VTO=-2 BETA=1m LAMBDA=0)\n\
         .output d\n",
    );
    let drain = f64::from(p.process_sample(0.0));
    let id = (18.0 - drain) / 4.7e3;
    let want = 1e-3 * (2.0 - id * 1e3) * (2.0 - id * 1e3);
    // GMIN across the gate junctions leaks 14 pA into the 1 MOhm gate
    // resistor, which lifts the gate by 14 uV: hence the tolerance.
    assert!((id - want).abs() < 5e-8, "{id} vs {want}");
    assert!(id > 0.5e-3 && id < 1.5e-3, "{id}");
    // Small-signal gain is -gm Rd / (1 + gm Rs) with gm = 2 beta (vgs - vto).
    let gm = 2.0 * 1e-3 * (2.0 - id * 1e3);
    let gain = -gm * 4.7e3 / (1.0 + gm * 1e3);
    let moved = f64::from(p.process_sample(0.01)) - drain;
    assert!(
        (moved / 0.01 - gain).abs() < 0.02 * gain.abs(),
        "{} vs {gain}",
        moved / 0.01
    );
}

#[test]
fn triode_stage_inverts_and_amplifies() {
    let mut p = build(
        "common cathode 12AX7\n\
         Vin in 0\n\
         Rg in g 68k\n\
         Rgl g 0 1Meg\n\
         U1 p g k ecc83\n\
         Rk k 0 1.5k\n\
         Ck k 0 22u\n\
         Rp b p 100k\n\
         Vb b 0 300\n\
         C1 p out 22n\n\
         Rl out 0 1Meg\n\
         .model ecc83 DZTRIODE()\n",
    );
    assert_eq!(p.nonlinear_port_count(), 2);
    let output = run(&mut p, &sine(1_000.0, 0.05, 9_600));
    let gain = steady_amplitude(&output, 960, 1_000.0) / 0.05;
    // A bypassed 12AX7 stage gives a gain of 50 to 70.
    assert!(gain > 40.0 && gain < 80.0, "gain {gain}");
    // Inverting: the output is low while the input is high.
    let n = 9_600 - 48 + 12;
    assert!(output[n] < 0.0, "{}", output[n]);
    assert_eq!(p.solver_stats().failures, 0);
}

#[test]
fn opamp_subcircuit_makes_an_inverting_amplifier() {
    let mut p = build(
        "inverting amplifier\n\
         Vin in 0\n\
         R1 in minus 1k\n\
         R2 minus out 4.7k\n\
         X1 0 minus out opamp\n\
         .subckt opamp inp inn out\n\
         Rin inp inn 2Meg\n\
         Ggain 0 stage inp inn 200\n\
         Rstage stage 0 1k\n\
         Cstage stage 0 31.83u\n\
         Gout 0 out stage out 13.33m\n\
         .ends\n",
    );
    let output = run(&mut p, &sine(200.0, 0.1, 4_800));
    let got = steady_amplitude(&output, 480, 200.0);
    assert!((got - 0.47).abs() < 2e-3, "gain {}", got / 0.1);
}

#[test]
fn moving_a_control_equals_building_at_that_position() {
    let netlist = |pos: f64| {
        format!(
            "clipper with tone\n\
             Vin in 0\n\
             R1 in a 2.2k\n\
             C1 a 0 22n\n\
             D1 a 0 d\n\
             D2 0 a d\n\
             PTone a w 0 50k taper=log pos={pos}\n\
             C2 w b 100n\n\
             PGain b b 0 20k pos={pos}\n\
             R2 b out 1k\n\
             R3 out 0 10k\n\
             .model d D(IS=2.52n N=1.752)\n"
        )
    };
    let input = sine(440.0, 2.0, 2_000);
    let mut moved = build(&netlist(0.5));
    for target in [0.0, 0.2, 0.9, 1.0] {
        for index in 0..2 {
            moved.set_control(index, target);
        }
        moved.reset();
        let mut fresh = build(&netlist(target));
        let (a, b) = (run(&mut moved, &input), run(&mut fresh, &input));
        let worst = a
            .iter()
            .zip(&b)
            .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
        assert!(worst < 2e-6, "position {target}: {worst}");
        // At the bottom of its travel the gain control shunts the signal.
        if target > 0.1 {
            assert!(steady_peak(&a, 500) > 1e-3, "position {target} is silent");
        }
    }
    assert_eq!(moved.control_index("tone"), Some(0));
    assert_eq!(moved.controls().nth(1).unwrap().name, "Gain");
    assert_eq!(moved.solver_stats().failures, 0);
}

#[test]
fn controls_know_whether_they_touch_the_nonlinear_solve() {
    // Gain sits in the feedback of the clipping stage; Volume divides the
    // output after a buffer, where no diode can feel it.
    let p = build(
        "clipper\n\
         Vin in 0\n\
         R1 in minus 10k\n\
         PGain minus mid mid 100k pos=0.5\n\
         Rmin mid drive 1k\n\
         D1 minus drive d\n\
         D2 drive minus d\n\
         E1 drive 0 0 minus 1e6\n\
         PVolume drive out 0 10k pos=0.5\n\
         .model d D(IS=2.52n N=1.752)\n",
    );
    assert!(p.control_shapes_nonlinear_solve(p.control_index("Gain").unwrap()));
    assert!(!p.control_shapes_nonlinear_solve(p.control_index("Volume").unwrap()));
}

#[test]
fn a_delay_line_gives_back_what_it_was_fed() {
    // 48 samples exactly: the impulse comes out untouched, 48 samples on.
    let mut p = build("delay\nVin in 0\nRin in 0 1k\nA1 out 0 in 0 delay=1m\nRl out 0 1k\n");
    let mut input = vec![0.0f32; 200];
    input[3] = 0.7;
    let output = run(&mut p, &input);
    for (n, &y) in output.iter().enumerate() {
        let want = if n == 51 { 0.7 } else { 0.0 };
        assert!((y - want).abs() < 1e-7, "sample {n}: {y}");
    }

    // 100.5 samples: between two samples the line interpolates, and a 1 kHz
    // tone comes out at full level, 100.5 samples late.
    let mut p = build("delay\nVin in 0\nRin in 0 1k\nA1 out 0 in 0 delay=2.09375m\nRl out 0 1k\n");
    let output = run(&mut p, &sine(1_000.0, 1.0, 4_800));
    for n in [2_000usize, 2_013, 3_777] {
        let want = (TAU * 1_000.0 * (n as f64 - 100.5) / RATE).sin();
        assert!(
            (f64::from(output[n]) - want).abs() < 1e-4,
            "sample {n}: {} vs {want}",
            output[n]
        );
    }
}

/// An echo: the line is fed the input plus half of its own output.
const ECHO: &str = "echo\n\
     Vin in 0\n\
     Rin in 0 1k\n\
     E1 a 0 in 0 1\n\
     E2 sum a wet 0 0.5\n\
     ATime wet 0 sum 0 min=1m max=4m pos=0\n\
     Rl wet 0 1k\n\
     .output wet\n";

#[test]
fn feedback_around_a_delay_line_makes_decaying_repeats() {
    let mut p = build(ECHO);
    let mut input = vec![0.0f32; 300];
    input[0] = 1.0;
    let output = run(&mut p, &input);
    for (n, &y) in output.iter().enumerate() {
        // Repeats every 48 samples, each half the one before.
        let want = if n > 0 && n % 48 == 0 {
            0.5f32.powi(n as i32 / 48 - 1)
        } else {
            0.0
        };
        assert!((y - want).abs() < 1e-6, "sample {n}: {y} vs {want}");
    }
}

#[test]
fn a_delay_time_is_a_control_that_glides() {
    let mut p = build(ECHO);
    let time = p.control_index("Time").unwrap();
    assert!(matches!(
        p.controls().next().unwrap().kind,
        robine_spice::ControlKind::DelayTime { min_seconds, max_seconds }
            if min_seconds == 1e-3 && max_seconds == 4e-3
    ));
    // The delay time is not part of the circuit's equations.
    assert!(!p.control_shapes_nonlinear_solve(time));

    // Halfway is geometric: 2 ms. While the line glides there a steady tone
    // is bent in pitch; once it has arrived, the repeats are 96 samples
    // apart.
    p.set_control(time, 0.5);
    run(&mut p, &sine(440.0, 0.2, 48_000));
    let mut input = vec![0.0f32; 48_000];
    let quiet = run(&mut p, &input);
    assert!(
        quiet[40_000..].iter().all(|v| v.abs() < 1e-6),
        "the echo has not died away"
    );
    input[0] = 1.0;
    let output = run(&mut p, &input[..400]);
    let peak = (1..400)
        .max_by(|&a, &b| output[a].abs().total_cmp(&output[b].abs()))
        .unwrap();
    assert_eq!(peak, 96, "first repeat at sample {peak}");
    assert!((output[192] - 0.5 * output[96]).abs() < 1e-3);

    // Reset empties the line and lands on the new time at once.
    run(&mut p, &sine(440.0, 0.2, 1_000));
    p.set_control(time, 1.0);
    p.reset();
    let output = run(&mut p, &input[..400]);
    assert!(output[..192].iter().all(|v| v.abs() < 1e-7));
    assert!((output[192] - 1.0).abs() < 1e-6, "{}", output[192]);
    assert_eq!(p.solver_stats().failures, 0);
}

#[test]
fn ganged_potentiometers_are_one_control() {
    // Two dividers in a row, each buffered, moved by one control: the level
    // is the square of what one would give.
    let p = |positions: &str| {
        build(&format!(
            "gang\n\
             Vin in 0\n\
             Rin in 0 1k\n\
             PLevel1 in a 0 10k {positions} gang=Level\n\
             E1 b 0 a 0 1\n\
             PLevel2 b c 0 10k gang=Level\n\
             E2 out 0 c 0 1\n\
             Rl out 0 1k\n"
        ))
    };
    let mut moved = p("pos=0.5");
    assert_eq!(moved.controls().len(), 1);
    assert_eq!(moved.controls().next().unwrap().name, "Level");
    // The second member starts where the first one is, whatever it says.
    assert!((moved.process_sample(1.0) - 0.25).abs() < 1e-6);
    moved.set_control(0, 0.8);
    assert!((moved.process_sample(1.0) - 0.64).abs() < 1e-6);
    assert!((p("pos=0.8").process_sample(1.0) - 0.64).abs() < 1e-6);
    // And the deck given to the reference simulator says the same.
    let deck = Circuit::parse(
        "gang\nVin in 0\nPLevel1 in a 0 10k gang=Level\nE1 b 0 a 0 1\nPLevel2 b out 0 10k gang=Level\n",
    )
    .unwrap()
    .to_spice(&[0.8]);
    assert_eq!(deck.matches("8e3").count(), 2, "{deck}");
}

#[test]
fn a_delay_line_rests_at_what_it_is_fed() {
    // The line sits on a 4.5 V bias: at rest it must already hold it, or
    // the circuit would start with a thump one delay long.
    let mut p = build(
        "biased delay\n\
         Vin in 0\n\
         C1 in a 100n\n\
         R1 bias a 1Meg\n\
         Vbias bias 0 4.5\n\
         A1 d 0 a 0 delay=5m\n\
         D1 d out dd\n\
         R2 out 0 10k\n\
         .model dd D(IS=2.52n N=1.752)\n",
    );
    let quiet = run(&mut p, &vec![0.0; 1_000]);
    assert!(quiet[0] > 3.5, "{}", quiet[0]);
    let spread = quiet
        .iter()
        .fold(0.0f32, |m, v| m.max((v - quiet[0]).abs()));
    assert!(spread < 1e-6, "{spread}");

    // Repeats that do not decay have no resting state.
    let runaway = Circuit::parse(
        "t\nVin in 0\nE1 a 0 in 0 1\nE2 s a w 0 1\nA1 w 0 s 0 delay=1m\n.output w\n",
    )
    .unwrap();
    assert!(matches!(runaway.build(RATE), Err(Error::Singular(_))));
}

/// A 1 MOhm input, the load a pedal or a DI presents to a guitar.
const HIGH_Z_INPUT: &str = "input\nVin in 0\nRin in 0 1Meg\n.output in\n";

#[test]
fn a_buffer_is_a_series_resistance() {
    let circuit = Circuit::parse("load\nVin in 0\nRload in 0 9k\n.output in\n").unwrap();
    let mut p = circuit
        .with_source(Source::Buffer {
            output_resistance: 1e3,
        })
        .unwrap()
        .build(RATE)
        .unwrap();
    assert!((p.process_sample(1.0) - 0.9).abs() < 1e-6);
    assert!(circuit
        .with_source(Source::Buffer {
            output_resistance: 0.0
        })
        .is_err());
    let same = circuit.with_source(Source::Ideal).unwrap();
    assert_eq!(same.element_count(), circuit.element_count());
}

#[test]
fn a_guitar_resonates_into_a_high_impedance() {
    let guitar = Guitar::single_coil();
    let circuit = Circuit::parse(HIGH_Z_INPUT)
        .unwrap()
        .with_source(Source::Guitar(guitar))
        .unwrap();
    let names: Vec<&str> = circuit.controls().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Guitar.Tone", "Guitar.Volume"]);

    // Run at 192 kHz so the bilinear warping of the resonance is small.
    let rate = 192_000.0;
    let level = |p: &mut Processor, frequency: f64| -> f64 {
        p.reset();
        let n = 19_200;
        let input: Vec<f32> = (0..n)
            .map(|k| (0.1 * (TAU * frequency * k as f64 / rate).sin()) as f32)
            .collect();
        let output = run(p, &input);
        let (mut re, mut im) = (0.0, 0.0);
        for (k, &y) in output.iter().enumerate().skip(n - 1_920) {
            let phase = TAU * frequency * k as f64 / rate;
            re += f64::from(y) * phase.cos();
            im += f64::from(y) * phase.sin();
        }
        2.0 * (re * re + im * im).sqrt() / 1_920.0 / 0.1
    };
    let mut p = circuit.build(rate).unwrap();
    // Pickup inductance against winding plus cable capacitance.
    let resonance =
        1.0 / (TAU * (guitar.inductance * (guitar.capacitance + guitar.cable_capacitance)).sqrt());
    assert!((resonance - 4_042.0).abs() < 5.0, "{resonance}");
    let (low, peak, high) = (
        level(&mut p, 200.0),
        level(&mut p, 4_000.0),
        level(&mut p, 12_000.0),
    );
    assert!(low > 0.9 && low < 1.0, "flat below the resonance: {low}");
    assert!(peak > 1.5 * low, "a peak at the resonance: {peak} vs {low}");
    assert!(high < 0.3 * low, "rolling off above it: {high}");

    // Tone at zero takes the peak away; volume at half takes level away.
    let tone = p.control_index("Guitar.Tone").unwrap();
    p.set_control(tone, 0.0);
    assert!(level(&mut p, 4_000.0) < 0.5 * peak);
    p.set_control(tone, 1.0);
    p.set_control(p.control_index("Guitar.Volume").unwrap(), 0.5);
    assert!(level(&mut p, 200.0) < 0.5 * low);

    // A source cannot be attached twice.
    assert!(matches!(
        circuit.with_source(Source::Guitar(guitar)),
        Err(Error::Unsupported(_))
    ));
}

const FUZZ: &str = "one transistor fuzz\n\
     Vin in 0\n\
     C1 in b 100n\n\
     R1 vcc b 470k\n\
     R2 vcc c 10k\n\
     Q1 c b e bc\n\
     R3 e 0 100\n\
     D1 c 0 d\n\
     D2 0 c d\n\
     C2 c out 100n\n\
     PVol out w 0 100k pos=0.7\n\
     Vcc vcc 0 9\n\
     .model bc NPN(IS=1e-14 BF=300 BR=2)\n\
     .model d D(IS=2.52n N=1.752)\n\
     .output w\n";

#[test]
fn output_does_not_depend_on_block_size() {
    let input = sine(196.0, 0.5, 3_000);
    let whole = run(&mut build(FUZZ), &input);
    for block in [1, 7, 64, 1_000] {
        let mut p = build(FUZZ);
        let mut output = vec![0.0f32; input.len()];
        for (i, o) in input.chunks(block).zip(output.chunks_mut(block)) {
            p.process(i, o);
        }
        assert_eq!(output, whole, "block {block}");
    }
    let mut in_place = input.clone();
    build(FUZZ).process_in_place(&mut in_place);
    assert_eq!(in_place, whole);
}

#[test]
fn reset_returns_to_the_operating_point() {
    let input = sine(196.0, 0.5, 2_000);
    let mut p = build(FUZZ);
    let rest = p.process_sample(0.0);
    p.reset();
    let first = run(&mut p, &input);
    assert!(
        first.iter().any(|v| (v - rest).abs() > 0.05),
        "the fuzz passes no signal"
    );
    p.reset();
    assert_eq!(run(&mut p, &input), first);

    // After a control move, reset lands on the new operating point: silence
    // in gives a constant out.
    p.set_control(0, 0.1);
    p.reset();
    let quiet = run(&mut p, &vec![0.0; 500]);
    let spread = quiet
        .iter()
        .fold(0.0f32, |m, v| m.max((v - quiet[0]).abs()));
    assert!(spread < 1e-6, "{spread}");
    assert_eq!(p.solver_stats().failures, 0);
}

#[test]
fn both_integration_rules_agree_on_a_slow_signal() {
    let circuit = Circuit::parse(FUZZ).unwrap();
    let input = sine(100.0, 0.3, 4_800);
    let mut trapezoidal = circuit.build_with(RATE, Integration::Trapezoidal).unwrap();
    let mut bdf2 = circuit.build_with(RATE, Integration::Bdf2).unwrap();
    assert_eq!(bdf2.integration(), Integration::Bdf2);
    let (a, b) = (run(&mut trapezoidal, &input), run(&mut bdf2, &input));
    let worst = a
        .iter()
        .zip(&b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    let peak = steady_peak(&a, 480) as f32;
    assert!(worst < 0.02 * peak, "{worst} of {peak}");
}

#[test]
fn unsolvable_circuits_are_refused_at_build_time() {
    // `a` hangs between two resistors that lead nowhere.
    let floating = Circuit::parse("t\nVin in 0\nR1 in out 1k\nR2 out 0 1k\nR3 a b 1k\n").unwrap();
    match floating.build(RATE) {
        Err(Error::Singular(message)) => assert!(message.contains('`'), "{message}"),
        other => panic!("{other:?}"),
    }
    // Two ideal sources fighting over one node.
    let loop_ = Circuit::parse("t\nVin in 0\nV2 in 0 1\nR1 in out 1k\nR2 out 0 1k\n").unwrap();
    assert!(matches!(loop_.build(RATE), Err(Error::Singular(_))));

    let ok = Circuit::parse("t\nVin in 0\nR1 in out 1k\nR2 out 0 1k\n").unwrap();
    assert!(matches!(ok.build(0.0), Err(Error::InvalidSampleRate(_))));
    assert!(matches!(
        ok.build(f64::NAN),
        Err(Error::InvalidSampleRate(_))
    ));
}

#[test]
fn exported_deck_is_plain_spice() {
    let circuit = Circuit::parse(FUZZ).unwrap();
    let deck = circuit.to_spice(&[0.25]);
    assert!(deck.contains("RPVol.low 0 w"), "{deck}");
    assert!(deck.contains("RPVol.high out w 7.5e4"), "{deck}");
    assert!(deck.contains("NPN(IS=1e-14 BF=3e2 BR=2e0)"), "{deck}");
    let echo = Circuit::parse(ECHO).unwrap().to_spice(&[1.0]);
    assert!(
        echo.contains("TATime ATime.b 0 ATime.c 0 Z0=50 TD=4e-3"),
        "{echo}"
    );
    assert!(
        !deck
            .lines()
            .any(|l| l.starts_with('P') || l.starts_with(".output")),
        "{deck}"
    );
    assert_eq!(circuit.input_source(), "Vin");
    assert_eq!(circuit.output_nodes(), ("w", "0"));
}

#[test]
fn a_periodic_source_is_an_oscillator() {
    // 1 V with 0.5 V of 100 Hz on top, halved by a divider.
    let mut p =
        build("lfo\nVin in 0\nRin in 0 1k\nVlfo a 0 SIN(1 0.5 100)\nR1 a out 1k\nR2 out 0 1k\n");
    let quiet = vec![0.0f32; 2_000];
    let first = run(&mut p, &quiet);
    for (n, &y) in first.iter().enumerate() {
        let want = 0.5 * (1.0 + 0.5 * (TAU * 100.0 * n as f64 / RATE).sin());
        assert!((f64::from(y) - want).abs() < 1e-6, "sample {n}: {y}");
    }
    // Reset starts the period again.
    p.reset();
    assert_eq!(run(&mut p, &quiet), first);

    // A current source making a triangle, 0 to 1 mA in 5 ms and back, into
    // 1 kOhm. It is at rest at the bottom.
    let mut p =
        build("triangle\nVin in 0\nRin in 0 1k\nI1 0 out PULSE(0 1m 0 5m 5m 0 10m)\nRl out 0 1k\n");
    let output = run(&mut p, &quiet);
    for (n, want) in [
        (0, 0.0),
        (120, 0.5),
        (240, 1.0),
        (360, 0.5),
        (480, 0.0),
        (600, 0.5),
    ] {
        assert!((output[n] - want).abs() < 1e-6, "sample {n}: {}", output[n]);
    }
}

#[test]
fn the_rate_of_a_periodic_source_is_a_control() {
    let netlist =
        "rate\nVin in 0\nRin in 0 1k\nVSpeed out 0 SIN(0 1 4) min=1 max=16\nRl out 0 1k\n";
    let mut p = build(netlist);
    let speed = p.control_index("Speed").unwrap();
    let control = p.controls().next().unwrap().clone();
    // 4 Hz is halfway, geometrically, between 1 Hz and 16 Hz.
    assert!((control.value - 0.5).abs() < 1e-12);
    assert!(matches!(
        control.kind,
        robine_spice::ControlKind::Rate { min_hertz, max_hertz }
            if min_hertz == 1.0 && max_hertz == 16.0
    ));
    assert!(!p.control_shapes_nonlinear_solve(speed));

    let quiet = vec![0.0f32; 6_000];
    let slow = run(&mut p, &quiet);
    assert!((f64::from(slow[3_000]) - (TAU * 4.0 * 3_000.0 / RATE).sin()).abs() < 1e-6);
    // Turned up while running, the oscillator carries on from where it is.
    p.set_control(speed, 1.0);
    let next = p.process_sample(0.0);
    let step = (TAU * 16.0 / RATE) as f32;
    assert!((next - slow[5_999]).abs() < 2.0 * step, "{next}");
    p.reset();
    let fast = run(&mut p, &quiet);
    for n in [1, 750, 3_000] {
        let want = (TAU * 16.0 * n as f64 / RATE).sin();
        assert!((f64::from(fast[n]) - want).abs() < 1e-6, "sample {n}");
    }
    // The deck given to the reference simulator says the same.
    let deck = Circuit::parse(netlist).unwrap().to_spice(&[1.0]);
    assert!(
        deck.contains("VSpeed out 0 SIN(0e0 1e0 1.6e1 0 0 0e0)"),
        "{deck}"
    );
    assert_eq!(p.solver_stats().failures, 0);
}

#[test]
fn a_voltage_sweeps_a_delay_line() {
    // 4 ms in the middle of 2 ms to 8 ms; half a volt doubles it, and the
    // sweep stops at the ends of the range.
    let swept = |volts: f64| {
        build(&format!(
            "sweep\nVin in 0\nRin in 0 1k\nVsweep s 0 {volts}\nRs s 0 1k\n\
             ATime out 0 in 0 min=2m max=8m pos=0.5 sweep=s\nRl out 0 1k\n"
        ))
    };
    let mut input = vec![0.0f32; 600];
    input[3] = 1.0;
    for (volts, samples) in [(0.0, 192), (0.5, 384), (-0.5, 96), (-2.0, 96), (3.0, 384)] {
        let output = run(&mut swept(volts), &input);
        let peak = (0..600)
            .max_by(|&a, &b| output[a].abs().total_cmp(&output[b].abs()))
            .unwrap();
        assert_eq!(peak, 3 + samples, "{volts} V");
        assert!(
            (output[peak] - 1.0).abs() < 1e-6,
            "{volts} V: {}",
            output[peak]
        );
    }

    // Swept by an oscillator, the line bends the pitch of a steady tone:
    // the level is still there, but no longer all at 1 kHz.
    let mut vibrato = build(
        "vibrato\nVin in 0\nRin in 0 1k\nVlfo s 0 SIN(0 0.2 6)\nRs s 0 1k\n\
         ATime out 0 in 0 min=2m max=8m pos=0.5 sweep=s\nRl out 0 1k\n",
    );
    let output = run(&mut vibrato, &sine(1_000.0, 1.0, 48_000));
    let tail = &output[24_000..];
    let level = (tail.iter().map(|v| f64::from(v * v)).sum::<f64>() / tail.len() as f64).sqrt();
    assert!((level - 0.5f64.sqrt()).abs() < 0.02, "{level}");
    assert!(steady_amplitude(&output, 24_000, 1_000.0) < 0.7);
    let deck = Circuit::parse(
        "t\nVin in 0\nRs s 0 1k\nATime out 0 in 0 min=2m max=8m sweep=s\nRl out 0 1k\n",
    )
    .unwrap()
    .to_spice(&[]);
    assert!(
        deck.contains("* ATime: its sweep by v(s) is not written"),
        "{deck}"
    );
}

#[test]
fn mosfet_stages_and_the_body_diode() {
    // Common source: beta = KP / 2 = 1 mA/V^2, one volt above threshold.
    let mut p = build(
        "common source\n\
         Vin in b\n\
         Vb b 0 3\n\
         M1 d in 0 0 fet\n\
         Rd vdd d 4.7k\n\
         Vdd vdd 0 18\n\
         .model fet NMOS(LEVEL=1 VTO=2 KP=2m)\n\
         .output d\n",
    );
    assert_eq!(p.nonlinear_port_count(), 2);
    for x in [0.0f64, 0.01, -0.2] {
        let want = 18.0 - 4.7e3 * 1e-3 * (1.0 + x) * (1.0 + x);
        let got = f64::from(p.process_sample(x as f32));
        assert!((got - want).abs() < 1e-5, "{x}: {got} vs {want}");
    }

    // A follower whose bulk is grounded: vs solves vs = Rs beta (vg - vs - vto)^2.
    let mut p = build(
        "follower\n\
         Vin in b\n\
         Vb b 0 5\n\
         M1 vdd in s 0 fet\n\
         Rs s 0 1k\n\
         Vdd vdd 0 18\n\
         .model fet NMOS(VTO=2 KP=2m)\n\
         .output s\n",
    );
    assert_eq!(p.nonlinear_port_count(), 3);
    let source = f64::from(p.process_sample(0.0));
    assert!(
        (source - (7.0 - 13f64.sqrt()) / 2.0).abs() < 1e-5,
        "{source}"
    );

    // Gate tied to drain: it conducts one way above its threshold, and the
    // other way through its body diode.
    let clipper = |model: &str| {
        build(&format!(
            "clipper\nVin in 0\nR1 in out 10k\nM1 out out 0 0 fet\n.model fet {model}\n"
        ))
    };
    let mut n = clipper("NMOS(VTO=2 KP=2m)");
    // (5 - v) / 10k = 1m (v - 2)^2 at v = 2.5.
    assert!((n.process_sample(5.0) - 2.5).abs() < 1e-5);
    let below = n.process_sample(-5.0);
    assert!(below < -0.5 && below > -0.8, "{below}");
    let mut p = clipper("PMOS(VTO=-2 KP=2m)");
    assert!((p.process_sample(-5.0) + 2.5).abs() < 1e-5);
    assert!((p.process_sample(5.0) + below).abs() < 1e-6);
    assert_eq!(n.solver_stats().failures + p.solver_stats().failures, 0);

    let deck = Circuit::parse(
        "t\nVin in 0\nR1 in out 10k\nM1 out out 0 0 fet W=30u L=10u\n.model fet PMOS(VTO=-2 KP=2m)\n",
    )
    .unwrap()
    .to_spice(&[]);
    assert!(deck.contains("M1 out out 0 0 m2"), "{deck}");
    assert!(
        deck.contains("PMOS(LEVEL=1 VTO=-2e0 KP=6e-3 LAMBDA=0e0 IS=1e-14)"),
        "{deck}"
    );
}

#[test]
fn early_effect_gives_a_transistor_an_output_conductance() {
    // The collector is held through 1 Ohm, across which its current is read.
    let mut p = build(
        "early\n\
         Vin in 0\n\
         R1 in c 1\n\
         Q1 c b 0 bc\n\
         Vb b 0 0.65\n\
         .model bc NPN(IS=1e-14 BF=200 VAF=100)\n\
         .output in c\n",
    );
    let (low, high) = (
        f64::from(p.process_sample(5.65)),
        f64::from(p.process_sample(10.65)),
    );
    assert!(low > 5e-4 && low < 2e-3, "{low}");
    // 5 V and 10 V across the collector junction, against 100 V.
    assert!((high / low - 1.10 / 1.05).abs() < 1e-4, "{}", high / low);
}

#[test]
fn a_junction_capacitance_filters_and_a_transit_time_stores_charge() {
    // Reverse biased at 5 V, the junction is 1 nF / sqrt(1 + 5): with
    // 100 kOhm, a low-pass at 3.9 kHz.
    let mut p = build(
        "varicap\n\
         Vin in b\n\
         Vb b 0 -5\n\
         R1 in out 100k\n\
         D1 out 0 d\n\
         .model d D(IS=1e-14 CJO=1n VJ=1 M=0.5)\n",
    );
    let c = 1e-9 / 6f64.sqrt();
    for frequency in [500.0, 2_000.0, 6_000.0] {
        p.reset();
        let output = run(&mut p, &sine(frequency, 0.01, 9_600));
        let w = 2.0 * RATE * (PI * frequency / RATE).tan();
        let want = 0.01 / (1.0 + (w * 100e3 * c).powi(2)).sqrt();
        let got = steady_amplitude(&output, 4_800, frequency);
        assert!(
            (got - want).abs() < 5e-3 * want,
            "{frequency} Hz: {got} vs {want}"
        );
    }

    // A slow rectifier keeps conducting backwards for a moment after its
    // voltage reverses, while it gives its stored charge back.
    let rectifier = |model: &str| {
        build(&format!(
            "rectifier\nVin in 0\nD1 in out d\nRl out 0 1k\n.model d D(IS=1e-9 N=1.8 {model})\n"
        ))
    };
    let input = sine(5_000.0, 3.0, 4_800);
    let lowest = |p: &mut Processor| run(p, &input).iter().fold(0.0f32, |m, &v| m.min(v));
    let (mut fast, mut slow) = (rectifier(""), rectifier("TT=20u"));
    assert!(lowest(&mut fast) > -1e-3);
    assert!(lowest(&mut slow) < -0.2);
    assert_eq!(
        fast.solver_stats().failures + slow.solver_stats().failures,
        0
    );

    // Both integration rules agree on it, and reset brings the charge back
    // to rest.
    let circuit = Circuit::parse(
        "stage\n\
         Vin in 0\n\
         C1 in b 100n\n\
         R1 vcc b 470k\n\
         R2 vcc c 10k\n\
         Q1 c b 0 bc\n\
         Vcc vcc 0 9\n\
         .model bc NPN(IS=1e-14 BF=300 VAF=60 TF=0.5n TR=50n CJE=12p CJC=6p)\n\
         .output c\n",
    )
    .unwrap();
    let input = sine(300.0, 0.02, 4_800);
    let mut trapezoidal = circuit.build_with(RATE, Integration::Trapezoidal).unwrap();
    let mut bdf2 = circuit.build_with(RATE, Integration::Bdf2).unwrap();
    let (a, b) = (run(&mut trapezoidal, &input), run(&mut bdf2, &input));
    let worst = a
        .iter()
        .zip(&b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(worst < 0.02 * (steady_peak(&a, 480) as f32), "{worst}");
    trapezoidal.reset();
    assert_eq!(run(&mut trapezoidal, &input), a);
    let deck = circuit.to_spice(&[]);
    assert!(
        deck.contains(
            "VAF=6e1 TF=5e-10 TR=5e-8 CJE=1.2e-11 VJE=7.5e-1 MJE=3.3e-1 FC=5e-1 CJC=6e-12"
        ),
        "{deck}"
    );
}
