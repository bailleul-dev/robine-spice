//! The components that can be placed on a schematic, as LiveSPICE would
//! write them when new.

use crate::{Attrs, Schematic, Symbol, ASSEMBLY};

/// The ohm sign LiveSPICE writes (U+2126, not the Greek omega).
const OHM: &str = "\u{2126}";

/// `(kind, name shown in the palette)`, in palette order.
pub const PALETTE: [(&str, &str); 23] = [
    ("Resistor", "Resistor"),
    ("Capacitor", "Capacitor"),
    ("Inductor", "Inductor"),
    ("Potentiometer", "Potentiometer"),
    ("VariableResistor", "Variable resistor"),
    ("Diode", "Diode"),
    ("BipolarJunctionTransistor", "Transistor (BJT)"),
    ("JunctionFieldEffectTransistor", "JFET"),
    ("Triode", "Triode"),
    ("Pentode", "Pentode"),
    ("OpAmp", "Op-amp"),
    ("IdealOpAmp", "Ideal op-amp"),
    ("Transformer", "Transformer"),
    ("CenterTapTransformer", "Centre-tap transformer"),
    ("SPDT", "Switch (2 throws)"),
    ("SP3T", "Switch (3 throws)"),
    ("Input", "Input"),
    ("Speaker", "Output"),
    ("Ground", "Ground"),
    ("Rail", "Supply rail"),
    ("VoltageSource", "Voltage source"),
    ("NamedWire", "Named wire"),
    ("Label", "Label"),
];

/// Prefix of the names given to new components of a kind, and its
/// properties with their defaults, in the order LiveSPICE writes them
/// (the name and the description come after them).
fn defaults(kind: &str) -> Option<(&'static str, Vec<(&'static str, String)>)> {
    let ohm = |v: &str| format!("{v}{OHM}");
    let s = |v: &str| v.to_string();
    Some(match kind {
        "Resistor" => ("R", vec![("Resistance", ohm("10 k"))]),
        "Capacitor" => ("C", vec![("Capacitance", s("100 nF"))]),
        "Inductor" => ("L", vec![("Inductance", s("1 H"))]),
        "Potentiometer" => (
            "Pot",
            vec![
                ("Resistance", ohm("100 k")),
                ("Wipe", s("0.5")),
                ("Sweep", s("Linear")),
            ],
        ),
        "VariableResistor" => (
            "Var",
            vec![
                ("Resistance", ohm("100 k")),
                ("Wipe", s("0.5")),
                ("Sweep", s("Linear")),
            ],
        ),
        "Diode" => (
            "D",
            vec![
                ("IS", s("2.52 nA")),
                ("n", s("1.752")),
                ("Type", s("Diode")),
                ("PartNumber", s("1N914")),
            ],
        ),
        "BipolarJunctionTransistor" => (
            "Q",
            vec![
                ("Type", s("NPN")),
                ("IS", s("10 fA")),
                ("BF", s("590")),
                ("BR", s("1")),
                ("PartNumber", s("BC239C")),
            ],
        ),
        "JunctionFieldEffectTransistor" => (
            "J",
            vec![
                ("Type", s("N")),
                ("IS", s("10 fA")),
                ("n", s("1")),
                ("Vt0", s("-2.021 V")),
                ("Beta", s("1.3143 m")),
                ("Lambda", s("4 m")),
                ("PartNumber", s("2N5952")),
            ],
        ),
        "Triode" => (
            "V",
            vec![
                ("Model", s("DempwolfZolzer")),
                // LiveSPICE's µ, the one of its Child-Langmuir 12AX7 (with
                // `K` below). With the Dempwolf–Zölzer fit below, the import
                // runs on the paper's µ instead (`dempwolf_zolzer_mu`).
                ("Mu", s("83.5")),
                ("K", s("1.73E-06")),
                ("Ex", s("1.4")),
                ("Kg", s("1060")),
                ("Kp", s("600")),
                ("Kvb", s("300")),
                ("Rgk", ohm("1 M")),
                ("Vg", s("330 mV")),
                ("Gamma", s("1.26")),
                ("G", s("0.002242")),
                ("Gg", s("0.0006177")),
                ("C", s("3.4")),
                ("Cg", s("9.901")),
                ("Xi", s("1.314")),
                ("Ig0", s("80.25 nA")),
                ("PartNumber", s("12AX7")),
            ],
        ),
        "Pentode" => (
            "V",
            vec![
                ("Mu", s("10.7")),
                ("Kg1", s("1672")),
                ("Kg2", s("4500")),
                ("Kp", s("41.16")),
                ("Kvb", s("12.7")),
                ("Ex", s("1.31")),
                ("PartNumber", s("6V6")),
            ],
        ),
        "OpAmp" => (
            "X",
            vec![
                ("Rin", ohm("2 M")),
                ("Rout", ohm("75 ")),
                ("Aol", s("200 k")),
                ("GBP", s("1 MHz")),
                ("PartNumber", s("UA741")),
            ],
        ),
        "IdealOpAmp" => ("X", vec![]),
        "Transformer" | "CenterTapTransformer" => ("TX", vec![("Turns", s("1:1"))]),
        "SPDT" | "SP3T" => ("SW", vec![("Position", s("0")), ("Group", s(""))]),
        "Input" => ("V", vec![("V0dBFS", s("1 V"))]),
        "Speaker" => (
            "S",
            vec![
                ("V0dBFS", s("1 V")),
                ("Impedance", format!("\u{221e} {OHM}")),
            ],
        ),
        "Ground" => ("GND", vec![]),
        "Rail" => ("V", vec![("Voltage", s("9 V"))]),
        "VoltageSource" => ("V", vec![("Voltage", s("9 V"))]),
        "NamedWire" => ("W", vec![("WireName", s("Name"))]),
        "Label" => ("_", vec![("Text", s("Label")), ("Subtext", s(""))]),
        _ => return None,
    })
}

impl Symbol {
    /// A new component of `kind` at `position`, named so that it clashes
    /// with nothing in `schematic`. `None` for a kind the palette does not
    /// have.
    pub fn new(kind: &str, position: crate::Point, schematic: &Schematic) -> Option<Symbol> {
        let (prefix, properties) = defaults(kind)?;
        let name = (1..)
            .map(|n| format!("{prefix}{n}"))
            .find(|name| schematic.symbols().all(|s| s.name() != name))?;
        let mut attrs = Attrs::default();
        // The part number goes after the name, as LiveSPICE writes it.
        for (key, value) in properties.iter().filter(|p| p.0 != "PartNumber") {
            attrs.set(key, value.clone());
        }
        attrs.set("Name", name);
        if let Some((_, part)) = properties.iter().find(|p| p.0 == "PartNumber") {
            attrs.set("PartNumber", part.clone());
        }
        attrs.set("Description", "");
        let namespace = if kind == "Pentode" {
            "Circuit.Components."
        } else {
            "Circuit."
        };
        Some(Symbol {
            kind: kind.to_string(),
            type_name: format!("{namespace}{kind}{ASSEMBLY}"),
            attrs,
            position,
            rotation: 0,
            flip: false,
        })
    }
}
