use crate::device::TriodeModel;
use crate::error::Error;
use crate::netlist::{self, delay_seconds, pot_halves, wave_hertz, Kind, Netlist, Shape};
use crate::solver::{controls_of, Control, Integration, Processor};
use crate::source::{self, Source};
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
        Ok(Circuit::from_netlist(netlist::parse(text)?))
    }

    fn from_netlist(net: Netlist) -> Circuit {
        let controls = controls_of(&net).into_iter().map(|c| c.0).collect();
        Circuit { net, controls }
    }

    /// This circuit driven through `source` instead of an ideal voltage
    /// source. The source's controls, if any, come after the circuit's own.
    pub fn with_source(&self, source: Source) -> Result<Circuit, Error> {
        Ok(Circuit::from_netlist(source::attach(&self.net, source)?))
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

    /// The circuit's controls (potentiometers, delay times) at their
    /// netlist positions, in netlist order. A [`Processor`] numbers its controls the same way.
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
        // Position of the control each element belongs to, if any.
        let mut position = vec![None; net.elements.len()];
        for (index, (control, members)) in controls_of(net).into_iter().enumerate() {
            for ei in members {
                position[ei] = Some(positions.get(index).copied().unwrap_or(control.value));
            }
        }
        for (ei, e) in net.elements.iter().enumerate() {
            let node = |i: usize| net.nodes[e.nodes[i]].as_str();
            let name = &e.name;
            // Writing to a String cannot fail.
            let _ = match e.kind {
                Kind::Resistor { r } => writeln!(out, "{name} {} {} {r:e}", node(0), node(1)),
                Kind::Capacitor { c } => writeln!(out, "{name} {} {} {c:e}", node(0), node(1)),
                // With the same token winding resistance this crate gives
                // an inductor at DC (see `DC_WINDING_RESISTANCE`): without
                // it, windings in parallel have no operating point.
                Kind::Inductor { l } => {
                    let _ = writeln!(out, "{name} {} {name}.w {l:e}", node(0));
                    writeln!(
                        out,
                        "R{name}.w {name}.w {} {:e}",
                        node(1),
                        crate::solver::DC_WINDING_RESISTANCE
                    )
                }
                Kind::VSource { dc, wave: None } | Kind::ISource { dc, wave: None } => {
                    writeln!(out, "{name} {} {} DC {dc:e}", node(0), node(1))
                }
                Kind::VSource {
                    wave: Some(wave), ..
                }
                | Kind::ISource {
                    wave: Some(wave), ..
                } => {
                    let hertz =
                        wave_hertz(wave.hertz, wave.range, position[ei].unwrap_or(wave.pos));
                    let function = match wave.shape {
                        Shape::Sine {
                            offset,
                            amplitude,
                            phase,
                        } => format!(
                            "SIN({offset:e} {amplitude:e} {hertz:e} 0 0 {:e})",
                            phase * 360.0
                        ),
                        Shape::Pulse {
                            low,
                            high,
                            rise,
                            width,
                            fall,
                        } => format!(
                            "PULSE({low:e} {high:e} 0 {:e} {:e} {:e} {:e})",
                            rise / hertz,
                            fall / hertz,
                            width / hertz,
                            1.0 / hertz
                        ),
                    };
                    writeln!(out, "{name} {} {} {function}", node(0), node(1))
                }
                Kind::Vccs { g: v } | Kind::Vcvs { gain: v } => writeln!(
                    out,
                    "{name} {} {} {} {} {v:e}",
                    node(0),
                    node(1),
                    node(2),
                    node(3)
                ),
                Kind::Diode(m) => {
                    let _ = write!(models, ".model m{ei} D(IS={:e} N={:e}", m.is, m.n);
                    if m.tt > 0.0 {
                        let _ = write!(models, " TT={:e}", m.tt);
                    }
                    let d = m.depletion;
                    if d.cj0 > 0.0 {
                        let _ = write!(
                            models,
                            " CJO={:e} VJ={:e} M={:e} FC={:e}",
                            d.cj0, d.vj, d.m, d.fc
                        );
                    }
                    if m.rs > 0.0 {
                        let _ = write!(models, " RS={:e}", m.rs);
                    }
                    if m.bv > 0.0 {
                        let _ = write!(models, " BV={:e} IBV={:e}", m.bv, m.ibv);
                    }
                    models.push_str(")\n");
                    writeln!(out, "{name} {} {} m{ei}", node(0), node(1))
                }
                Kind::Bjt(m) => {
                    let polarity = if m.pnp { "PNP" } else { "NPN" };
                    let _ = write!(
                        models,
                        ".model m{ei} {polarity}(IS={:e} BF={:e} BR={:e}",
                        m.is, m.bf, m.br
                    );
                    // Only what departs from SPICE's defaults is written.
                    let extras = [
                        ("VAF", m.inv_vaf, m.inv_vaf > 0.0, true),
                        ("VAR", m.inv_var, m.inv_var > 0.0, true),
                        ("TF", m.tf, m.tf > 0.0, false),
                        ("TR", m.tr, m.tr > 0.0, false),
                        ("NF", m.nf, m.nf != 1.0, false),
                        ("NR", m.nr, m.nr != 1.0, false),
                        ("ISE", m.ise, m.ise > 0.0, false),
                        ("NE", m.ne, m.ise > 0.0, false),
                        ("ISC", m.isc, m.isc > 0.0, false),
                        ("NC", m.nc, m.isc > 0.0, false),
                        ("IKF", m.inv_ikf, m.inv_ikf > 0.0, true),
                        ("IKR", m.inv_ikr, m.inv_ikr > 0.0, true),
                        ("XTF", m.xtf, m.xtf > 0.0, false),
                        ("VTF", m.inv_vtf * 1.44, m.inv_vtf > 0.0, true),
                        ("ITF", m.itf, m.xtf > 0.0, false),
                        ("RB", m.rb, m.rb > 0.0, false),
                        ("RBM", m.rbm, m.rb > 0.0, false),
                        ("IRB", m.irb, m.irb > 0.0, false),
                        ("RE", m.re, m.re > 0.0, false),
                        ("RC", m.rc, m.rc > 0.0, false),
                    ];
                    for (key, value, given, inverted) in extras {
                        if given {
                            let value = if inverted { 1.0 / value } else { value };
                            let _ = write!(models, " {key}={value:e}");
                        }
                    }
                    for (c, v, grading, layer) in
                        [("CJE", "VJE", "MJE", m.be), ("CJC", "VJC", "MJC", m.bc)]
                    {
                        if layer.cj0 > 0.0 {
                            let _ = write!(
                                models,
                                " {c}={:e} {v}={:e} {grading}={:e} FC={:e}",
                                layer.cj0, layer.vj, layer.m, layer.fc
                            );
                        }
                    }
                    models.push_str(")\n");
                    writeln!(out, "{name} {} {} {} m{ei}", node(0), node(1), node(2))
                }
                // The channel's width and length are folded into KP.
                Kind::Mosfet(m) => {
                    let polarity = if m.p_channel { "PMOS" } else { "NMOS" };
                    let _ = writeln!(
                        models,
                        ".model m{ei} {polarity}(LEVEL=1 VTO={:e} KP={:e} LAMBDA={:e} IS={:e})",
                        m.vto,
                        2.0 * m.beta,
                        m.lambda,
                        m.is
                    );
                    writeln!(
                        out,
                        "{name} {} {} {} {} m{ei}",
                        node(0),
                        node(1),
                        node(2),
                        node(3)
                    )
                }
                Kind::Cccs { gain, control } => writeln!(
                    out,
                    "{name} {} {} {} {gain:e}",
                    node(0),
                    node(1),
                    net.elements[control].name
                ),
                Kind::Jfet(m) => {
                    let polarity = if m.p_channel { "PJF" } else { "NJF" };
                    let _ = write!(
                        models,
                        ".model m{ei} {polarity}(VTO={:e} BETA={:e} LAMBDA={:e} IS={:e}",
                        m.vto, m.beta, m.lambda, m.is
                    );
                    if m.gs.cj0 > 0.0 || m.gd.cj0 > 0.0 {
                        let _ = write!(
                            models,
                            " CGS={:e} CGD={:e} PB={:e} FC={:e}",
                            m.gs.cj0, m.gd.cj0, m.gs.vj, m.gs.fc
                        );
                    }
                    models.push_str(")\n");
                    writeln!(out, "{name} {} {} {} m{ei}", node(0), node(1), node(2))
                }
                // SPICE has no tubes: their currents are written out as
                // behavioural sources, grid then plate (then screen).
                Kind::Triode(model) => {
                    let (p, g, k) = (node(0), node(1), node(2));
                    let (grid, plate) = match model {
                        TriodeModel::DempwolfZolzer {
                            g: gk,
                            mu,
                            gamma,
                            c,
                            gg,
                            xi,
                            cg,
                            ig0,
                        } => {
                            let grid = format!(
                                "({gg:e}*pwr(ln(1+exp({cg:e}*v({g},{k})))/{cg:e},{xi:e})+{ig0:e})"
                            );
                            let cathode = format!(
                                "{gk:e}*pwr(ln(1+exp({c:e}*(v({p},{k})/{mu:e}+v({g},{k}))))/{c:e},{gamma:e})"
                            );
                            (grid.clone(), format!("{cathode}-{grid}"))
                        }
                        TriodeModel::ChildLangmuir { mu, k: perveance } => (
                            "0".to_string(),
                            format!("{perveance:e}*pwr(max({mu:e}*v({g},{k})+v({p},{k}),0),1.5)"),
                        ),
                    };
                    let _ = writeln!(out, "B{name}.g {g} {k} I={grid}");
                    writeln!(out, "B{name}.p {p} {k} I={plate}")
                }
                Kind::Pentode(m) => {
                    let (p, g, s, k) = (node(0), node(1), node(2), node(3));
                    let (a, b, c) = m.knee();
                    let (lo, hi) = (m.vg - m.kn, m.vg + m.kn);
                    let _ = writeln!(
                        out,
                        "B{name}.g {g} {k} I=v({g},{k})<{lo:e} ? 0 : (v({g},{k})>{hi:e} ? (v({g},{k})-({:e}))/{:e} : {a:e}*v({g},{k})*v({g},{k})+({b:e})*v({g},{k})+({c:e}))",
                        m.vg, m.rgk
                    );
                    let _ = writeln!(
                        out,
                        "B{name}.s {s} {k} I=pwr(max(v({s},{k})/{:e}+v({g},{k}),0),{:e})/{:e}",
                        m.mu, m.ex, m.kg2
                    );
                    writeln!(
                        out,
                        "B{name}.p {p} {k} I=(v({s},{k})>0 && v({p},{k})>0) ? 2*pwr(max(v({s},{k}),1e-9)/{kp:e}*ln(1+exp({kp:e}*(1/{mu:e}+v({g},{k})/max(v({s},{k}),1e-9)))),{ex:e})/{kg1:e}*atan(v({p},{k})/{kvb:e}) : 0",
                        kp = m.kp,
                        mu = m.mu,
                        ex = m.ex,
                        kg1 = m.kg1,
                        kvb = m.kvb
                    )
                }
                // An ideal delay, the SPICE way: a matched transmission
                // line between two buffers. The line halves the voltage,
                // the second buffer gives it back.
                Kind::Delay {
                    seconds,
                    range,
                    pos,
                    swept,
                } => {
                    let seconds = delay_seconds(seconds, range, position[ei].unwrap_or(pos));
                    if swept {
                        // SPICE's line has one length: the sweep is left out.
                        let _ =
                            writeln!(out, "* {name}: its sweep by v({}) is not written", node(4));
                    }
                    let _ = writeln!(out, "E{name}.in {name}.a 0 {} {} 1", node(2), node(3));
                    let _ = writeln!(out, "R{name}.in {name}.a {name}.b 50");
                    let _ = writeln!(out, "T{name} {name}.b 0 {name}.c 0 Z0=50 TD={seconds:e}");
                    let _ = writeln!(out, "R{name}.out {name}.c 0 50");
                    writeln!(out, "E{name} {} {} {name}.c 0 2", node(0), node(1))
                }
                Kind::Pot { r, taper, pos } => {
                    let pos = position[ei].unwrap_or(pos);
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
