//! What drives the circuit's input. A netlist's input is an ideal voltage
//! source; a real pedal is fed by a guitar or by the output of another
//! device, and the difference is audible: the pickup is a resonant circuit
//! that the pedal's input loads.

use crate::error::Error;
use crate::netlist::{Element, Kind, Netlist, Taper};

/// What stands between the input signal and the circuit's input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    /// Nothing: the signal is applied with zero impedance, as the netlist
    /// says.
    Ideal,
    /// The output of a buffer, a buffered pedal or a preamp.
    Buffer {
        /// Output resistance in ohms, typically a few hundred.
        output_resistance: f64,
    },
    /// A passive guitar plugged straight in.
    Guitar(Guitar),
}

/// A passive guitar as an electrical network: the pickup (a voltage in
/// series with its inductance and resistance, across its winding
/// capacitance), the tone control, the volume control and the cable.
///
/// The input signal is the pickup's electromotive force. A recording made
/// through a DI box is not that: it is the same network loaded by the DI,
/// with the resonance already in it, so feeding one through this model
/// applies part of the resonance twice.
///
/// Adds two controls to the circuit, `Guitar.Tone` and `Guitar.Volume`,
/// both at full by default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guitar {
    /// Pickup inductance in henries.
    pub inductance: f64,
    /// Pickup DC resistance in ohms.
    pub resistance: f64,
    /// Winding capacitance in farads.
    pub capacitance: f64,
    /// Volume potentiometer in ohms (audio taper).
    pub volume_pot: f64,
    /// Tone potentiometer in ohms (audio taper).
    pub tone_pot: f64,
    /// Tone capacitor in farads.
    pub tone_capacitor: f64,
    /// Cable capacitance in farads.
    pub cable_capacitance: f64,
}

impl Guitar {
    /// Typical single-coil guitar: 2.5 H, 6 kOhm, 120 pF pickup, 250 kOhm
    /// controls, 22 nF tone capacitor, 3 m of cable (500 pF). Textbook
    /// figures, not a measurement of any instrument.
    pub fn single_coil() -> Guitar {
        Guitar {
            inductance: 2.5,
            resistance: 6e3,
            capacitance: 120e-12,
            volume_pot: 250e3,
            tone_pot: 250e3,
            tone_capacitor: 22e-9,
            cable_capacitance: 500e-12,
        }
    }

    /// Typical humbucker guitar: 4.5 H, 8 kOhm, 100 pF pickup, 500 kOhm
    /// controls, 22 nF tone capacitor, 3 m of cable (500 pF). Textbook
    /// figures, not a measurement of any instrument.
    pub fn humbucker() -> Guitar {
        Guitar {
            inductance: 4.5,
            resistance: 8e3,
            capacitance: 100e-12,
            volume_pot: 500e3,
            tone_pot: 500e3,
            tone_capacitor: 22e-9,
            cable_capacitance: 500e-12,
        }
    }
}

/// `net` with `source` inserted between its input source and the node that
/// source drove.
pub(crate) fn attach(net: &Netlist, source: Source) -> Result<Netlist, Error> {
    let mut net = net.clone();
    let (jack, ground) = (
        net.elements[net.input].nodes[0],
        net.elements[net.input].nodes[1],
    );

    let mut parts: Vec<(&str, [&str; 3], Kind)> = Vec::new();
    match source {
        Source::Ideal => return Ok(net),
        Source::Buffer { output_resistance } => {
            positive("output resistance", output_resistance)?;
            parts.push((
                "RBuffer",
                ["emf", "jack", ""],
                Kind::Resistor {
                    r: output_resistance,
                },
            ));
        }
        Source::Guitar(g) => {
            for (what, value) in [
                ("pickup inductance", g.inductance),
                ("pickup resistance", g.resistance),
                ("winding capacitance", g.capacitance),
                ("volume potentiometer", g.volume_pot),
                ("tone potentiometer", g.tone_pot),
                ("tone capacitor", g.tone_capacitor),
                ("cable capacitance", g.cable_capacitance),
            ] {
                positive(what, value)?;
            }
            let full = |r: f64| Kind::Pot {
                r,
                taper: Taper::Log,
                pos: 1.0,
            };
            parts.extend([
                (
                    "LGuitar.pickup",
                    ["emf", "guitar.coil", ""],
                    Kind::Inductor { l: g.inductance },
                ),
                (
                    "RGuitar.pickup",
                    ["guitar.coil", "guitar.pickup", ""],
                    Kind::Resistor { r: g.resistance },
                ),
                (
                    "CGuitar.pickup",
                    ["guitar.pickup", "ground", ""],
                    Kind::Capacitor { c: g.capacitance },
                ),
                // Tone: a variable resistance from the pickup to the tone
                // capacitor, largest (brightest) at full.
                (
                    "PGuitar.Tone",
                    ["guitar.tone", "guitar.tone", "guitar.pickup"],
                    full(g.tone_pot),
                ),
                (
                    "CGuitar.tone",
                    ["guitar.tone", "ground", ""],
                    Kind::Capacitor {
                        c: g.tone_capacitor,
                    },
                ),
                (
                    "PGuitar.Volume",
                    ["guitar.pickup", "jack", "ground"],
                    full(g.volume_pot),
                ),
                (
                    "CGuitar.cable",
                    ["jack", "ground", ""],
                    Kind::Capacitor {
                        c: g.cable_capacitance,
                    },
                ),
            ]);
        }
    }

    let node = |name: &str, net: &mut Netlist| -> Result<usize, Error> {
        match name {
            "jack" => Ok(jack),
            "ground" => Ok(ground),
            name => {
                let name = if name == "emf" { "source.emf" } else { name };
                if let Some(ix) = net.nodes.iter().position(|n| n.eq_ignore_ascii_case(name)) {
                    // Created by an earlier part of this same source.
                    return Ok(ix);
                }
                net.nodes.push(name.to_string());
                Ok(net.nodes.len() - 1)
            }
        }
    };
    for taken in ["source.emf", "guitar.coil", "guitar.pickup", "guitar.tone"] {
        if net.nodes.iter().any(|n| n.eq_ignore_ascii_case(taken)) {
            return Err(Error::Unsupported(format!(
                "the circuit already has a node `{taken}`: is a source attached twice?"
            )));
        }
    }
    for (name, nodes, kind) in parts {
        if net
            .elements
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(name))
        {
            return Err(Error::Unsupported(format!(
                "the circuit already has an element `{name}`"
            )));
        }
        let nodes = nodes
            .iter()
            .filter(|n| !n.is_empty())
            .map(|n| node(n, &mut net))
            .collect::<Result<Vec<_>, _>>()?;
        net.elements.push(Element {
            gang: None,
            name: name.to_string(),
            nodes,
            kind,
        });
    }
    let emf = node("emf", &mut net)?;
    let input = net.input;
    net.elements[input].nodes[0] = emf;
    Ok(net)
}

fn positive(what: &str, value: f64) -> Result<(), Error> {
    if value.is_finite() && value > 0.0 {
        Ok(())
    } else {
        Err(Error::Unsupported(format!(
            "the source's {what} must be positive, not {value}"
        )))
    }
}
