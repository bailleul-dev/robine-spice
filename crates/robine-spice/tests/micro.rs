//! The seam where a network stands in for one component's law: what it may
//! do to a processor, and what it may not.

use robine_spice::{Circuit, MicroNet, Processor};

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

/// A one-port network of arbitrary weights, for a box of volts.
fn net(signature: &str, ports: usize, half_box: f64) -> MicroNet {
    let hidden = 4;
    MicroNet::new(
        signature.into(),
        ports,
        vec![0.0; ports],
        vec![0.3; ports],
        vec![1e-3; ports],
        (vec![-half_box; ports], vec![half_box; ports]),
        vec![
            (
                ports,
                hidden,
                (0..ports * hidden).map(|k| 0.3 + 0.1 * k as f32).collect(),
                vec![0.0; hidden],
            ),
            (
                hidden,
                ports,
                (0..hidden * ports).map(|k| 0.2 - 0.05 * k as f32).collect(),
                vec![0.0; ports],
            ),
        ],
    )
    .unwrap()
}

fn signal(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 3.0 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin())
        .collect()
}

fn play(fx: &mut Processor, input: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0; input.len()];
    fx.process(input, &mut out);
    out
}

#[test]
fn a_circuit_lists_its_devices() {
    let fx = clipper();
    assert_eq!(fx.device_count(), 1);
    assert_eq!(fx.device_kind(0), "diode-pair");
    assert_eq!(fx.device_ports(0), 1);
    assert_eq!(fx.device_first_port(0), 0);
    let mut i = [0.0];
    fx.device_law(0, &[0.5], &mut i);
    assert!(i[0] > 0.0);
    fx.device_law(0, &[-0.5], &mut i);
    assert!(i[0] < 0.0);
}

#[test]
fn it_refuses_a_network_that_is_not_for_that_device() {
    let mut fx = clipper();
    assert!(fx.set_micro(0, net("diode-pair #0", 2, 1.0)).is_err()); // ports
    assert!(fx.set_micro(0, net("triode #0", 1, 1.0)).is_err()); // kind
    assert!(fx.set_micro(1, net("diode-pair #1", 1, 1.0)).is_err()); // no such device
    assert!(!fx.micro_active(0));
    assert!(!fx.set_micro_active(0, true), "nothing to switch to yet");
    assert!(fx.set_micro(0, net("diode-pair #0", 1, 1.0)).is_ok());
    assert!(fx.micro_active(0));
}

#[test]
fn switching_back_gives_the_analytic_law_to_the_bit() {
    let input = signal(4800);
    let reference = play(&mut clipper(), &input);

    let mut fx = clipper();
    fx.set_micro(0, net("diode-pair #0", 1, 5.0)).unwrap();
    let learned = play(&mut fx, &input);
    assert_ne!(learned, reference, "the network is another law");
    assert!(learned.iter().all(|v| v.is_finite()));

    // Between two samples, nothing restarts.
    assert!(fx.set_micro_active(0, false));
    fx.reset();
    assert_eq!(play(&mut fx, &input), reference);
    fx.set_micro_active(0, true);
    fx.reset();
    assert_eq!(play(&mut fx, &input), learned);

    fx.clear_micro(0);
    fx.reset();
    assert_eq!(play(&mut fx, &input), reference);
}

#[test]
fn outside_its_box_the_analytic_law_answers() {
    let input = signal(4800);
    let reference = play(&mut clipper(), &input);
    let mut fx = clipper();
    // A box too small for the diode ever to stay in it.
    fx.set_micro(0, net("diode-pair #0", 1, 1e-6)).unwrap();
    assert_eq!(fx.micro_outside(), 0);
    let out = play(&mut fx, &input);
    assert!(fx.micro_outside() > 1000);
    // Almost always outside the box: the analytic law, so the same sound but
    // for the few samples that crossed zero.
    let worst = out
        .iter()
        .zip(&reference)
        .fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(worst < 0.02, "worst difference {worst}");
}
