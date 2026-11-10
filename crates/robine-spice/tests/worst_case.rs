//! Where the audio thread's budget goes when the amp collapses: the cost
//! of the worst samples, not the mean. A crackle is one block of samples
//! over budget, so the figure that matters is the worst mean over any
//! block-sized window.

use robine_spice::{Circuit, Processor};

fn ac30(level: f64) -> Processor {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../circuits/vox-ac30-top-boost.cir"
    );
    let text = std::fs::read_to_string(path).unwrap();
    let mut fx = Circuit::parse(&text).unwrap().build(48_000.0).unwrap();
    let controls = fx.controls().len();
    for c in 0..controls {
        fx.set_control(c, level);
    }
    fx.reset();
    fx
}

fn sine(hz: f32, volts: f32, seconds: f32) -> Vec<f32> {
    (0..(48_000.0 * seconds) as usize)
        .map(|n| volts * (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin())
        .collect()
}

fn profile(name: &str, fx: &Processor, input: &[f32]) {
    // The least time each sample took over a few runs: the work is the
    // same every run, what varies is the operating system's interference.
    let mut ns: Vec<u64> = vec![u64::MAX; input.len()];
    let mut steps: Vec<u64> = Vec::with_capacity(input.len());
    let mut failures = 0;
    for run in 0..5 {
        let mut fx = fx.clone();
        let mut before = fx.solver_stats().iterations;
        let mut out = 0.0f32;
        for (&x, least) in input.iter().zip(&mut ns) {
            let began = std::time::Instant::now();
            out += fx.process_sample(x).abs();
            *least = (*least).min(began.elapsed().as_nanos() as u64);
            if run == 0 {
                let now = fx.solver_stats().iterations;
                steps.push(now - before);
                before = now;
            }
        }
        assert!(out.is_finite());
        failures = fx.solver_stats().failures;
    }
    // The worst mean over any 64-sample window: one engine block. At
    // 48 kHz a block of 64 samples has 1333 µs; past that, a crackle.
    let worst_window = ns
        .windows(64)
        .map(|w| w.iter().sum::<u64>() / 64)
        .max()
        .unwrap();
    let sorted = |v: &[u64]| {
        let mut v = v.to_vec();
        v.sort_unstable();
        v
    };
    let at = |v: &[u64], q: f64| v[((v.len() - 1) as f64 * q) as usize];
    let (ns_s, steps_s) = (sorted(&ns), sorted(&steps));
    println!(
        "{name:22} ns mean {:5} p90 {:5} p99 {:5} max {:6} | worst 64-window {:5} ns ({:3.0}% of 20833) | steps mean {:.2} p99 {} max {} | failures {failures}",
        ns.iter().sum::<u64>() / ns.len() as u64,
        at(&ns_s, 0.90),
        at(&ns_s, 0.99),
        ns_s.last().unwrap(),
        worst_window,
        100.0 * worst_window as f64 / 20_833.0,
        steps.iter().sum::<u64>() as f64 / steps.len() as f64,
        at(&steps_s, 0.99),
        steps_s.last().unwrap(),
    );
}

#[test]
#[ignore = "profiled in a release build"]
fn where_the_budget_goes_when_the_amp_collapses() {
    for (label, level) in [("default", 0.5), ("full", 1.0)] {
        let fx = ac30(level);
        println!("-- controls {label}");
        profile("soft 220 Hz 0.1 V", &fx, &sine(220.0, 0.1, 2.0));
        profile("loud 220 Hz 2 V", &fx, &sine(220.0, 2.0, 2.0));
        profile("bright loud 3 kHz 2 V", &fx, &sine(3_000.0, 2.0, 2.0));
        profile("sag burst 82 Hz 2 V", &fx, &sine(82.0, 2.0, 2.0));
    }
}

/// Writes each regime's output raw, to compare two builds of the solver:
/// `WC_DUMP=dir cargo test --release dump_outputs -- --ignored`.
#[test]
#[ignore = "a tool, not a test"]
fn dump_outputs() {
    let dir = std::env::var("WC_DUMP").unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for (label, level) in [("default", 0.5), ("full", 1.0)] {
        for (name, hz, volts) in [
            ("soft", 220.0, 0.1),
            ("loud", 220.0, 2.0),
            ("bright", 3_000.0, 2.0),
            ("sag", 82.0, 2.0),
        ] {
            let mut fx = ac30(level);
            let input = sine(hz, volts, 2.0);
            let mut out = vec![0.0f32; input.len()];
            fx.process(&input, &mut out);
            let bytes: Vec<u8> = out.iter().flat_map(|v| v.to_le_bytes()).collect();
            std::fs::write(format!("{dir}/{label}-{name}.raw"), bytes).unwrap();
        }
    }
}
