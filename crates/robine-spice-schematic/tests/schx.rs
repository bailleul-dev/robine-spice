//! LiveSPICE's own example schematics: read, written back, and converted.

use robine_spice::Circuit;
use robine_spice_schematic::{catalog::PALETTE, shape, Element, Schematic, Symbol};
use std::path::PathBuf;

/// `(schematic, the netlist of it, from this crate)`: in the circuit
/// library, or kept beside the schematic when the library has another
/// board of the same pedal (the Big Muff there is the NYC Tone Wicker).
const FIXTURES: [(&str, &str); 4] = [
    ("MXR Distortion +.schx", "../../circuits/mxr-distortion-plus.cir"),
    ("Big Muff Pi.schx", "tests/fixtures/big-muff-pi-livespice.cir"),
    (
        "Marshall JCM800 2203 Preamp.schx",
        "../../circuits/marshall-jcm800-2203-preamp.cir",
    ),
    ("Fender 5e3.schx", "../../circuits/fender-5e3.cir"),
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(name: &str) -> String {
    std::fs::read_to_string(root().join("tests/fixtures").join(name)).unwrap()
}

#[test]
fn a_schematic_written_back_is_the_same_file() {
    for (name, _) in FIXTURES {
        let original = read(name);
        let schematic = Schematic::parse(&original).unwrap();
        assert!(schematic.symbols().count() > 5, "{name}");
        assert_eq!(schematic.to_xml(), original, "{name}");
    }
}

#[test]
fn the_netlist_is_the_one_in_the_circuit_library() {
    // Comment lines aside (the header says where a netlist comes from).
    // The one deliberate difference: the 5E3's tone pot is an audio taper in
    // the library (f47c822, "Tone 1M Log") where the schematic has it linear.
    let code = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| !l.starts_with('*'))
            .map(|l| match l.starts_with("PTone ") {
                true => l.replace("taper=log", "taper=lin"),
                false => l.to_string(),
            })
            .collect()
    };
    for (name, netlist) in FIXTURES {
        let ours = Schematic::parse(&read(name))
            .unwrap()
            .to_netlist(name)
            .unwrap();
        let kept = std::fs::read_to_string(root().join(netlist)).unwrap();
        assert_eq!(code(&ours), code(&kept), "{name}");
        Circuit::parse(&ours).unwrap().build(48_000.0).unwrap();
    }
}

#[test]
fn editing_a_schematic_changes_its_netlist() {
    let mut schematic = Schematic::parse(&read("MXR Distortion +.schx")).unwrap();
    let before = schematic.to_netlist("t").unwrap();
    for element in &mut schematic.elements {
        if let Element::Symbol(symbol) = element {
            if symbol.name() == "R4" {
                symbol.attrs.set("Resistance", "1 kΩ");
            }
        }
    }
    let after = schematic.to_netlist("t").unwrap();
    assert!(
        before.contains("R4 n6 n7 4.7e3") && after.contains("R4 n6 n7 1e3"),
        "{after}"
    );
    // Removing a wire leaves a terminal hanging, which the netlist names.
    let wire = schematic
        .elements
        .iter()
        .position(|e| matches!(e, Element::Wire(..)))
        .unwrap();
    schematic.elements.remove(wire);
    assert!(schematic.to_netlist("t").unwrap().contains("open1"));
    // And what is written is still read back as the same schematic.
    assert_eq!(Schematic::parse(&schematic.to_xml()).unwrap(), schematic);
}

#[test]
fn what_is_not_a_schematic_is_refused() {
    assert!(Schematic::parse("<Circuit />").is_err());
    assert!(Schematic::parse("not xml").is_err());
    assert!(Schematic::parse(
        "<Schematic><Element Type=\"Circuit.Wire\" A=\"1\" B=\"2,3\" /></Schematic>"
    )
    .is_err());
}

#[test]
fn every_palette_component_can_be_placed_drawn_and_read_back() {
    let mut schematic = Schematic::default();
    for (k, (kind, label)) in PALETTE.iter().enumerate() {
        let symbol =
            Symbol::new(kind, (k as i32 * 60, 0), &schematic).unwrap_or_else(|| panic!("{kind}"));
        assert!(!label.is_empty() && !symbol.name().is_empty(), "{kind}");
        // It has terminals where the converter expects them, and a drawing.
        let terminals = symbol.terminals().unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert_eq!(terminals.is_empty(), *kind == "Label", "{kind}");
        assert_eq!(
            shape::strokes(&symbol).is_empty(),
            *kind == "Label",
            "{kind}"
        );
        schematic.elements.push(Element::Symbol(symbol));
    }
    // Names are unique, per prefix.
    let mut names: Vec<&str> = schematic.symbols().map(Symbol::name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), PALETTE.len());
    assert_eq!(Schematic::parse(&schematic.to_xml()).unwrap(), schematic);
    assert!(Symbol::new("Flux capacitor", (0, 0), &schematic).is_none());
}

#[test]
fn a_schematic_drawn_from_the_palette_simulates() {
    // Input, a resistor, a diode to ground, output across the diode.
    let mut schematic = Schematic::default();
    let place = |kind: &str, at: (i32, i32), schematic: &mut Schematic| {
        let symbol = Symbol::new(kind, at, schematic).unwrap();
        schematic.elements.push(Element::Symbol(symbol));
    };
    place("Input", (0, 0), &mut schematic);
    place("Ground", (0, 40), &mut schematic);
    place("Diode", (100, 0), &mut schematic);
    place("Ground", (100, 40), &mut schematic);
    place("Speaker", (160, 0), &mut schematic);
    place("Ground", (160, 40), &mut schematic);
    // A resistor laid flat between the input and the diode.
    let mut resistor = Symbol::new("Resistor", (50, -40), &schematic).unwrap();
    resistor.rotation = -1;
    schematic.elements.push(Element::Symbol(resistor));
    for (a, b) in [
        ((0, -20), (0, -40)),
        ((0, -40), (30, -40)),
        ((70, -40), (160, -40)),
        ((100, -40), (100, -20)),
        ((160, -40), (160, -20)),
        ((0, 20), (0, 40)),
        ((100, 20), (100, 40)),
        ((160, 20), (160, 40)),
    ] {
        schematic.elements.push(Element::Wire(a, b));
    }
    let netlist = schematic.to_netlist("drawn").unwrap();
    assert!(!netlist.contains("open"), "{netlist}");
    let mut processor = Circuit::parse(&netlist).unwrap().build(48_000.0).unwrap();
    // The diode conducts for positive input and clips it.
    let clipped = (0..200)
        .map(|_| processor.process_sample(5.0))
        .last()
        .unwrap();
    assert!(clipped > 0.3 && clipped < 1.0, "{clipped}");
}

#[test]
fn a_sine_source_drawn_from_the_palette_oscillates() {
    // A voltage source across the output, set to a sine the way LiveSPICE
    // writes one; the input reaches the same node through a resistor.
    let mut schematic = Schematic::default();
    let place = |kind: &str, at: (i32, i32), schematic: &mut Schematic| {
        let symbol = Symbol::new(kind, at, schematic).unwrap();
        schematic.elements.push(Element::Symbol(symbol));
    };
    place("Input", (0, 0), &mut schematic);
    place("Ground", (0, 40), &mut schematic);
    let mut source = Symbol::new("VoltageSource", (100, 0), &schematic).unwrap();
    source.attrs.set("Voltage", "2*Sin[2*Pi*100*t] V");
    schematic.elements.push(Element::Symbol(source));
    place("Ground", (100, 40), &mut schematic);
    place("Speaker", (160, 0), &mut schematic);
    place("Ground", (160, 40), &mut schematic);
    let mut resistor = Symbol::new("Resistor", (50, -40), &schematic).unwrap();
    resistor.rotation = -1;
    schematic.elements.push(Element::Symbol(resistor));
    for (a, b) in [
        ((0, -20), (0, -40)),
        ((0, -40), (30, -40)),
        ((70, -40), (160, -40)),
        ((100, -40), (100, -20)),
        ((160, -40), (160, -20)),
        ((0, 20), (0, 40)),
        ((100, 20), (100, 40)),
        ((160, 20), (160, 40)),
    ] {
        schematic.elements.push(Element::Wire(a, b));
    }
    let netlist = schematic.to_netlist("drawn").unwrap();
    assert!(netlist.contains("SIN(0e0 2e0 1e2)"), "{netlist}");
    let mut processor = Circuit::parse(&netlist).unwrap().build(48_000.0).unwrap();
    let output: Vec<f32> = (0..481).map(|_| processor.process_sample(0.0)).collect();
    // 100 Hz at 48 kHz: at rest, a quarter period later at its peak, and
    // back through zero after half a period.
    assert!(output[0].abs() < 1e-6, "{}", output[0]);
    assert!((output[120].abs() - 2.0).abs() < 1e-5, "{}", output[120]);
    assert!(output[240].abs() < 1e-4, "{}", output[240]);
    // The file is still one LiveSPICE reads: the property is untouched.
    let again = Schematic::parse(&schematic.to_xml()).unwrap();
    assert_eq!(again, schematic);
}

#[test]
fn a_new_triode_plays_the_papers_12ax7() {
    let mut schematic = Schematic::default();
    let triode = Symbol::new("Triode", (0, 0), &schematic).unwrap();
    schematic.elements.push(Element::Symbol(triode));
    for (kind, at) in [("Input", (-120, 0)), ("Speaker", (120, 0))] {
        let symbol = Symbol::new(kind, at, &schematic).unwrap();
        schematic.elements.push(Element::Symbol(symbol));
    }
    // LiveSPICE's own µ in the file, the paper's in the netlist.
    assert!(schematic.to_xml().contains("Mu=\"83.5\""));
    let netlist = schematic.to_netlist("t").unwrap();
    assert!(netlist.contains("MU=1.032e2"), "{netlist}");
}
