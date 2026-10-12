//! LiveSPICE's own example schematics: read, written back, and converted.

use robine_spice::Circuit;
use robine_spice_schematic::{Element, Schematic};
use std::path::PathBuf;

/// `(schematic, the netlist of it kept in circuits/)`.
const FIXTURES: [(&str, &str); 4] = [
    ("MXR Distortion +.schx", "mxr-distortion-plus.cir"),
    ("Big Muff Pi.schx", "big-muff-pi.cir"),
    (
        "Marshall JCM800 2203 Preamp.schx",
        "marshall-jcm800-2203-preamp.cir",
    ),
    ("Fender 5e3.schx", "fender-5e3.cir"),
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
    let code = |text: &str| -> Vec<String> {
        text.lines()
            .filter(|l| !l.starts_with('*'))
            .map(str::to_string)
            .collect()
    };
    for (name, netlist) in FIXTURES {
        let ours = Schematic::parse(&read(name))
            .unwrap()
            .to_netlist(name)
            .unwrap();
        let kept = std::fs::read_to_string(root().join("../../circuits").join(netlist)).unwrap();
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
