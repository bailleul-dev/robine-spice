//! The seam where a network stands in for Newton: what it may do to a
//! processor, and what it may not.

use robine_spice::{Circuit, Processor, Solver, Surrogate};

const CLIPPER: &str = "Diode clipper
Vin in 0
R1 in out 2.2k
C1 out 0 10n
D1 out 0 d1n914
D2 0 out d1n914
PLevel out wiper 0 100k taper=log pos=0.8
.model d1n914 D(IS=2.52n N=1.752)
.input Vin
.output wiper";

fn clipper() -> Processor {
    Circuit::parse(CLIPPER).unwrap().build(48_000.0).unwrap()
}

/// A network with arbitrary weights for the clipper's two ports and its
/// one control, from a fixed pseudo-random sequence. With `previous` it
/// reads the previous sample's solution too.
fn nonsense_reading(ports: usize, previous: bool) -> Surrogate {
    let mut seed = 12345u32;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
    };
    let inputs = ports + 1 + if previous { ports } else { 0 };
    let hidden = 5;
    let w1: Vec<f32> = (0..inputs * hidden).map(|_| next()).collect();
    let w2: Vec<f32> = (0..hidden * ports).map(|_| next()).collect();
    Surrogate::new(
        ports,
        vec!["Level".into()],
        previous,
        false,
        vec![0.0; inputs],
        vec![1.0; inputs],
        vec![1e-3; ports],
        vec![
            (inputs, hidden, w1, vec![0.0; hidden]),
            (hidden, ports, w2, vec![0.0; ports]),
        ],
    )
    .unwrap()
}

fn nonsense(ports: usize) -> Surrogate {
    nonsense_reading(ports, false)
}

fn signal(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 3.0 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin())
        .collect()
}

#[test]
fn only_newton_can_be_chosen_without_a_network() {
    let mut fx = clipper();
    assert_eq!(fx.solver(), Solver::Newton);
    assert!(!fx.set_solver(Solver::Guided));
    assert!(!fx.set_solver(Solver::Surrogate));
    assert!(fx.set_solver(Solver::Newton));
}

#[test]
fn a_network_for_another_circuit_is_refused() {
    let mut fx = clipper();
    assert!(fx.set_surrogate(nonsense(3)).is_err());
    let n = fx.nonlinear_port_count();
    let other = Surrogate::new(
        n,
        vec!["Nothing".into()],
        false,
        false,
        vec![0.0; n + 1],
        vec![1.0; n + 1],
        vec![1.0; n],
        vec![(n + 1, n, vec![0.0; (n + 1) * n], vec![0.0; n])],
    )
    .unwrap();
    let error = fx.set_surrogate(other).unwrap_err().to_string();
    assert!(error.contains("Nothing"), "{error}");
    assert!(fx.surrogate().is_none());
}

#[test]
fn a_surrogate_of_jumps_starts_newton_at_the_previous_solution_plus_them() {
    // All weights zero: the jump is zero, so guided Newton starts exactly
    // at the previous solution and answers as plain Newton does, taking
    // about as many steps.
    let mut fx = clipper();
    let ports = fx.nonlinear_port_count();
    let inputs = ports + 1 + ports;
    let hidden = 4;
    let zero = Surrogate::new(
        ports,
        vec!["Level".into()],
        true,
        true,
        vec![0.0; inputs],
        vec![1.0; inputs],
        vec![1.0; ports],
        vec![
            (
                inputs,
                hidden,
                vec![0.0; inputs * hidden],
                vec![0.0; hidden],
            ),
            (hidden, ports, vec![0.0; hidden * ports], vec![0.0; ports]),
        ],
    )
    .unwrap();
    assert!(zero.jumps());
    let again = Surrogate::parse(&zero.to_text()).unwrap();
    assert_eq!(again, zero);
    fx.set_surrogate(zero).unwrap();
    assert!(fx.set_solver(Solver::Guided));
    let input = signal(4_800);
    let mut reference = clipper();
    let (mut a, mut b) = (vec![0.0; input.len()], vec![0.0; input.len()]);
    reference.process(&input, &mut a);
    fx.process(&input, &mut b);
    let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let worst = a
        .iter()
        .zip(&b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(worst < 1e-4 * peak, "{worst} of {peak}");
    // No more than twice plain Newton's steps: the zero jump is the
    // previous solution, the start Newton would have taken (the line
    // predictor aside).
    let (own, guided) = (
        reference.solver_stats().iterations,
        fx.solver_stats().iterations,
    );
    assert!(guided <= 2 * own, "{guided} guided steps against {own}");
}

#[test]
fn a_surrogate_reading_the_previous_solution_round_trips_and_guides() {
    let mut fx = clipper();
    let net = nonsense_reading(fx.nonlinear_port_count(), true);
    assert!(net.previous());
    let again = Surrogate::parse(&net.to_text()).unwrap();
    assert_eq!(again, net);
    fx.set_surrogate(net).unwrap();
    assert!(fx.set_solver(Solver::Guided));
    let input = signal(4_800);
    let mut reference = clipper();
    let (mut a, mut b) = (vec![0.0; input.len()], vec![0.0; input.len()]);
    reference.process(&input, &mut a);
    fx.process(&input, &mut b);
    let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let worst = a
        .iter()
        .zip(&b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(worst < 1e-4 * peak, "{worst} of {peak}");
}

#[test]
fn newton_started_from_any_guess_gives_the_answer_of_newton() {
    // The network is nonsense, so every guess is wrong: the answer must
    // still be Newton's, to its tolerance.
    let input = signal(4_800);
    let (mut reference, mut guided) = (clipper(), clipper());
    guided
        .set_surrogate(nonsense(guided.nonlinear_port_count()))
        .unwrap();
    assert!(guided.set_solver(Solver::Guided));
    let (mut a, mut b) = (vec![0.0; input.len()], vec![0.0; input.len()]);
    reference.process(&input, &mut a);
    guided.process(&input, &mut b);
    let peak = a.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let worst = a
        .iter()
        .zip(&b)
        .fold(0.0f32, |m, (x, y)| m.max((x - y).abs()));
    assert!(peak > 0.3, "the clipper does not play: {peak}");
    assert!(worst < 1e-4 * peak, "{worst} against a peak of {peak}");
    assert_eq!(guided.solver_stats().failures, 0);
}

#[test]
fn the_solver_can_be_switched_while_playing_and_newton_picks_up() {
    let input = signal(4_800);
    let mut fx = clipper();
    let ports = fx.nonlinear_port_count();
    fx.set_surrogate(nonsense(ports)).unwrap();
    let mut out = vec![0.0f32; input.len()];
    for (n, (chunk, o)) in input.chunks(480).zip(out.chunks_mut(480)).enumerate() {
        assert!(fx.set_solver(match n % 3 {
            0 => Solver::Surrogate,
            1 => Solver::Guided,
            _ => Solver::Newton,
        }));
        fx.process(chunk, o);
    }
    assert!(out.iter().all(|v| v.is_finite()), "a sample is not finite");
    // After the last switch to Newton the processor is where Newton
    // would be on its own signal: it converges.
    assert_eq!(fx.solver_stats().failures, 0);
}
