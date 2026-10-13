//! Every netlist shipped in `circuits/` must parse, find an operating
//! point and process audio without the solver ever giving up, at its
//! netlist settings and with every control at either end of its travel.

use robine_spice::Circuit;
use std::path::{Path, PathBuf};

fn netlists() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../circuits");
    let list = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "cir"))
            .collect()
    };
    let mut found = list(&root);
    found.extend(list(&root.join("basics")));
    found.sort();
    found
}

/// A quarter second of a guitar-like signal rising to `peak` volts.
fn signal(peak: f32) -> Vec<f32> {
    (0..12_000)
        .map(|n| {
            let t = n as f32 / 48_000.0;
            let partials =
                0.5 * (691.15 * t).sin() + 0.3 * (3_287.7 * t).sin() + 0.2 * (13_933.0 * t).sin();
            peak * (t * 4.0).min(1.0) * partials
        })
        .collect()
}

#[test]
fn every_circuit_runs_at_every_extreme() {
    let circuits = netlists();
    assert!(
        circuits.len() >= 40,
        "only {} netlists found",
        circuits.len()
    );
    let input = signal(0.5);
    let mut output = vec![0.0f32; input.len()];
    for path in circuits {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let circuit = Circuit::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(
            circuit.warnings().is_empty(),
            "{name}: {:?}",
            circuit.warnings()
        );
        let mut processor = circuit
            .build(48_000.0)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let controls = processor.controls().len();
        for setting in [None, Some(0.0), Some(1.0)] {
            if let Some(value) = setting {
                if controls == 0 {
                    continue;
                }
                for index in 0..controls {
                    processor.set_control(index, value);
                }
            }
            processor.reset();
            processor.process(&input, &mut output);
            assert!(
                output.iter().all(|v| v.is_finite()),
                "{name} at {setting:?}: output is not finite"
            );
            assert_eq!(
                processor.solver_stats().failures,
                0,
                "{name} at {setting:?}: the solver gave up"
            );
        }
    }
}

#[test]
fn every_circuit_exports_a_deck_without_extensions() {
    for path in netlists() {
        let circuit = Circuit::read(&path).unwrap();
        let positions: Vec<f64> = circuit.controls().iter().map(|c| c.value).collect();
        let deck = circuit.to_spice(&positions);
        for line in deck.lines().skip(1) {
            let first = line.chars().next().unwrap_or('*').to_ascii_uppercase();
            assert!(
                "*.RCLVIGEFDQJMBT".contains(first),
                "{}: `{line}` is not plain SPICE",
                path.display()
            );
        }
    }
}
