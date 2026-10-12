use crate::error::Error;
use crate::netlist::{self, pot_halves, Kind, Netlist};
use crate::solver::{pot_of, Control, Integration, Processor};
use std::fmt::Write as _;
use std::path::Path;

/// A parsed circuit: the description, independent of any sample rate.
///
/// Parsing allocates and belongs off the audio thread. Call
/// [`build`](Circuit::build) to get a [`Processor`].
#[derive(Debug, Clone)]
pub struct Circuit {
    net: Netlist,
    controls: Vec<Control>,
}

impl Circuit {
    /// Parse a netlist from text.
    pub fn parse(text: &str) -> Result<Circuit, Error> {
        let net = netlist::parse(text)?;
        let controls = net
            .elements
            .iter()
            .filter_map(pot_of)
            .map(|(name, resistance, taper, value)| Control {
                name,
                value,
                resistance,
                taper,
            })
            .collect();
        Ok(Circuit { net, controls })
    }

    /// Parse a netlist from bytes (an embedded or downloaded file).
    pub fn parse_bytes(bytes: &[u8]) -> Result<Circuit, Error> {
        let text = std::str::from_utf8(bytes)
            .map_err(|e| Error::Io(format!("netlist is not UTF-8: {e}")))?;
        Circuit::parse(text)
    }

    /// Read and parse a netlist file.
    pub fn read(path: impl AsRef<Path>) -> Result<Circuit, Error> {
        let path = path.as_ref();
        let bytes =
            std::fs::read(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        Circuit::parse_bytes(&bytes)
    }

    /// The netlist's title line.
    pub fn title(&self) -> &str {
        &self.net.title
    }

    /// The circuit's potentiometers at their netlist positions, in netlist
    /// order. A [`Processor`] numbers its controls the same way.
    pub fn controls(&self) -> &[Control] {
        &self.controls
    }

    /// Things the parser accepted but does not simulate, such as model
    /// parameters beyond the ones listed in the crate documentation.
    pub fn warnings(&self) -> &[String] {
        &self.net.warnings
    }

    /// Name of the voltage source the audio input drives.
    pub fn input_source(&self) -> &str {
        &self.net.elements[self.net.input].name
    }

    /// The two nodes the output voltage is measured between (the second is
    /// `"0"` for a ground-referenced output).
    pub fn output_nodes(&self) -> (&str, &str) {
        (
            &self.net.nodes[self.net.output.0],
            &self.net.nodes[self.net.output.1],
        )
    }

    /// Number of nodes, ground excluded.
    pub fn node_count(&self) -> usize {
        self.net.nodes.len() - 1
    }

    /// Number of primitive elements once subcircuits are expanded.
    pub fn element_count(&self) -> usize {
        self.net.elements.len()
    }

    /// Prepare the circuit for processing at `sample_rate` hertz: reduce
    /// its equations and find its operating point. Allocates; do it off the
    /// audio thread.
    pub fn build(&self, sample_rate: f64) -> Result<Processor, Error> {
        self.build_with(sample_rate, Integration::default())
    }

    /// [`build`](Circuit::build) with an explicit integration rule.
    pub fn build_with(
        &self,
        sample_rate: f64,
        integration: Integration,
    ) -> Result<Processor, Error> {
        Processor::new(&self.net, sample_rate, integration)
    }

    /// The circuit as a plain SPICE deck with no extensions: subcircuits
    /// expanded and each potentiometer written as two resistors at the given
    /// positions (netlist positions for controls beyond the slice).
    ///
    /// This is what the reference simulator is given, so that it and this
    /// crate simulate the same circuit by construction.
    pub fn to_spice(&self, positions: &[f64]) -> String {
        let net = &self.net;
        let mut out = format!("* {}\n", net.title);
        let mut models = String::new();
        let mut control = 0;
        for (ei, e) in net.elements.iter().enumerate() {
            let node = |i: usize| net.nodes[e.nodes[i]].as_str();
            let name = &e.name;
            // Writing to a String cannot fail.
            let _ = match e.kind {
                Kind::Resistor { r } => writeln!(out, "{name} {} {} {r:e}", node(0), node(1)),
                Kind::Capacitor { c } => writeln!(out, "{name} {} {} {c:e}", node(0), node(1)),
                Kind::Inductor { l } => writeln!(out, "{name} {} {} {l:e}", node(0), node(1)),
                Kind::VSource { dc } | Kind::ISource { dc } => {
                    writeln!(out, "{name} {} {} DC {dc:e}", node(0), node(1))
                }
                Kind::Vccs { g: v } | Kind::Vcvs { gain: v } => writeln!(
                    out,
                    "{name} {} {} {} {} {v:e}",
                    node(0),
                    node(1),
                    node(2),
                    node(3)
                ),
                Kind::Diode { is, n } => {
                    let _ = writeln!(models, ".model m{ei} D(IS={is:e} N={n:e})");
                    writeln!(out, "{name} {} {} m{ei}", node(0), node(1))
                }
                Kind::Bjt { pnp, is, bf, br } => {
                    let polarity = if pnp { "PNP" } else { "NPN" };
                    let _ = writeln!(
                        models,
                        ".model m{ei} {polarity}(IS={is:e} BF={bf:e} BR={br:e})"
                    );
                    writeln!(out, "{name} {} {} {} m{ei}", node(0), node(1), node(2))
                }
                Kind::Pot { r, taper, pos } => {
                    let pos = positions.get(control).copied().unwrap_or(pos);
                    control += 1;
                    let (low, high) = pot_halves(r, taper, pos.clamp(0.0, 1.0));
                    let _ = writeln!(
                        out,
                        "* {name}: {r:e} ohm {} potentiometer at {pos}",
                        taper.name()
                    );
                    if e.nodes[2] != e.nodes[1] {
                        let _ = writeln!(out, "R{name}.low {} {} {low:e}", node(2), node(1));
                    }
                    if e.nodes[0] != e.nodes[1] {
                        let _ = writeln!(out, "R{name}.high {} {} {high:e}", node(0), node(1));
                    }
                    Ok(())
                }
            };
        }
        out.push_str(&models);
        out
    }
}
