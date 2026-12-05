//! The real-time engine.
//!
//! The circuit is written as a modified nodal analysis system discretised
//! with the trapezoidal rule, then reduced once, at build time, to the only
//! quantities a sample needs (the "DK" or nodal state-space method):
//!
//! ```text
//!   [ port voltages  ]         [ states ]
//!   [ state readouts ]  =  F · [ input  ]  +  K · (port currents)
//!   [ output         ]         [ 1      ]
//! ```
//!
//! Each sample is then one small matrix product, a Newton solve whose size
//! is the number of nonlinear ports (not the number of nodes), and a state
//! update. Potentiometers are kept out of the factored matrix as extra
//! linear ports, so moving one is a low-rank correction of `F` and `K`
//! rather than a new factorisation.

// Index loops read like the algebra they implement.
#![allow(clippy::needless_range_loop)]

use crate::device::{Device, GMIN};
use crate::error::Error;
use crate::fused::Fused;
use crate::linalg::{factor_columns, lu_factor, lu_solve, solve_factored};
use crate::micro::MicroNet;
use crate::netlist::{
    delay_seconds, pot_halves, wave_hertz, Element, Kind, Netlist, Shape, Taper, GROUND,
};
use crate::pair::Pair;
use crate::surrogate::Surrogate;

/// Newton stops once a step moves no port voltage by more than this
/// (volts). That last step is still taken, and convergence is quadratic, so
/// the solution is far closer than this to the exact one.
const TOLERANCE: f64 = 1e-6;
/// Time constant with which a delay line moves to a new delay time, seconds.
/// A delay that jumped would click; one that glides bends the pitch of what
/// is in the line, as a tape or a bucket-brigade chip does.
const DELAY_GLIDE_SECONDS: f64 = 0.05;
/// Iteration cap per sample: bounds the worst case on the audio thread.
const MAX_ITERATIONS: usize = 50;
/// Iteration cap for the operating point, which runs off the hot path.
const MAX_DC_ITERATIONS: usize = 200;
/// Gauss-Legendre nodes and weights on `0..=1`, four points: where, along
/// a sample interval, the nonlinear ports are solved when antialiasing is
/// on (see [`Processor::set_antialiasing`]).
const AVERAGING: [(f64, f64); 4] = [
    (0.069_431_844_202_973_71, 0.173_927_422_568_726_93),
    (0.330_009_478_207_571_87, 0.326_072_577_431_273_07),
    (0.669_990_521_792_428_1, 0.326_072_577_431_273_07),
    (0.930_568_155_797_026_3, 0.173_927_422_568_726_93),
];
/// Resistance given to an inductor when solving the operating point (ohms).
pub(crate) const DC_WINDING_RESISTANCE: f64 = 1e-6;
/// Source-stepping ramp used when the operating point does not converge
/// directly.
const DC_STEPS: usize = 50;
/// A sample whose solve does not converge from the previous sample's
/// solution is solved again with its drive stepped from where the previous
/// solution stands to where it goes (see [`step_drive`]): the first share
/// of the way, then twice as much after a step that converges and half as
/// much after one that does not, down to the smallest share.
const DRIVE_FIRST_SHARE: f64 = 0.25;
const DRIVE_SMALLEST_SHARE: f64 = 1.0 / 256.0;
/// Iterations the stepped drive may take on one sample, on top of the
/// direct solve's `MAX_ITERATIONS`: still a bound on the audio thread.
const DRIVE_STEPPING_ITERATIONS: u64 = 8 * MAX_ITERATIONS as u64;

/// The rule used to turn the circuit's differential equations into a
/// per-sample recurrence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Integration {
    /// Trapezoidal rule: second order, no numerical damping, and the usual
    /// frequency warping of the bilinear transform. It leaves a decaying
    /// sample-rate oscillation behind hard switching events in stiff
    /// circuits (an op-amp slamming into its rails).
    #[default]
    Trapezoidal,
    /// Second-order backward differentiation: no such oscillation, at the
    /// price of some damping of the top octave.
    Bdf2,
}

impl Integration {
    /// `k` such that a capacitor's companion conductance is `k C` and an
    /// inductor's companion resistance is `k L`, for a sample period `t`.
    fn companion(self, t: f64) -> f64 {
        match self {
            Integration::Trapezoidal => 2.0 / t,
            Integration::Bdf2 => 1.5 / t,
        }
    }
}

/// Something on the circuit that can be turned while it runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    /// Name of the control (the netlist name of its element without the
    /// leading letter).
    pub name: String,
    /// Position, `0..=1`.
    pub value: f64,
    /// What the position sets.
    pub kind: ControlKind,
}

/// What a [`Control`] acts on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ControlKind {
    /// The wiper of a potentiometer.
    Potentiometer {
        /// Total track resistance in ohms.
        resistance: f64,
        /// How the position maps to the resistance split.
        taper: Taper,
    },
    /// The time of a delay line, geometric between its two ends.
    DelayTime {
        /// Delay at position 0, seconds.
        min_seconds: f64,
        /// Delay at position 1, seconds.
        max_seconds: f64,
    },
    /// The frequency of a periodic source, geometric between its two ends.
    Rate {
        /// Frequency at position 0, hertz.
        min_hertz: f64,
        /// Frequency at position 1, hertz.
        max_hertz: f64,
    },
}

/// What finds the port currents every sample (see
/// [`Processor::set_solver`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Solver {
    /// Newton's method on the devices' own equations. The reference: it is
    /// what a network is trained against and what it is checked by.
    #[default]
    Newton,
    /// Newton's method, started from what a [`Surrogate`] says. The answer
    /// is Newton's, to the same tolerance: the network only chooses where
    /// to start, which takes fewer steps when it is right and costs the
    /// steps it would have taken anyway when it is not.
    Guided,
    /// The [`Surrogate`]'s answer, taken as it is. The cheapest, and as
    /// right as the network is in the regime being played.
    Surrogate,
}

/// Counters describing how the nonlinear solver has behaved since the
/// processor was built.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SolverStats {
    /// Newton iterations performed on the audio path.
    pub iterations: u64,
    /// Samples for which Newton hit its iteration cap, both from the
    /// previous sample's solution and with the sample's drive stepped
    /// towards it from there. The processor keeps running from the last
    /// solution it found when that happens.
    pub failures: u64,
}

/// `x[pos] - x[neg]`, where a missing index is ground.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Probe {
    pos: Option<usize>,
    neg: Option<usize>,
}

impl Probe {
    fn between(a: usize, b: usize) -> Probe {
        Probe {
            pos: a.checked_sub(1),
            neg: b.checked_sub(1),
        }
    }
}

/// The voltage of every node held at a fixed one by ideal DC sources from
/// ground (a supply rail, a rail less a source's drop), `None` for the
/// others. The input's source is not fixed, nor a periodic one, nor one a
/// current-controlled source senses (what it carries is then read).
fn fixed_nodes(net: &Netlist) -> Vec<Option<f64>> {
    let sensed: Vec<usize> = net
        .elements
        .iter()
        .filter_map(|e| match e.kind {
            Kind::Cccs { control, .. } => Some(control),
            _ => None,
        })
        .collect();
    let mut fixed = vec![None; net.nodes.len()];
    fixed[0] = Some(0.0);
    loop {
        let mut grew = false;
        for (ei, e) in net.elements.iter().enumerate() {
            let Kind::VSource { dc, wave: None } = e.kind else {
                continue;
            };
            if ei == net.input || sensed.contains(&ei) {
                continue;
            }
            let (plus, minus) = (e.nodes[0], e.nodes[1]);
            match (fixed[plus], fixed[minus]) {
                (Some(_), Some(_)) | (None, None) => {}
                (Some(p), None) => {
                    fixed[minus] = Some(p - dc);
                    grew = true;
                }
                (None, Some(m)) => {
                    fixed[plus] = Some(m + dc);
                    grew = true;
                }
            }
        }
        if !grew {
            return fixed;
        }
    }
}

/// How the netlist maps onto unknowns, ports and states. Shared by the
/// transient and the DC system so that their rows line up.
struct Layout {
    /// Number of unknowns: node voltages then branch currents.
    n: usize,
    /// Branch-current unknown of each element that has one.
    branch: Vec<Option<usize>>,
    devices: Vec<(Device, usize)>,
    ports: Vec<Probe>,
    /// The single diodes so far, by device index, with the nodes of their
    /// port (inner anode, cathode): what a clamp's second diode looks for.
    diodes: Vec<(usize, usize, usize)>,
    /// Element index and readout of each state (capacitor voltage or
    /// inductor current).
    states: Vec<(usize, Probe)>,
    /// Potentiometer track halves.
    sections: Vec<Probe>,
    /// Element index and input (the voltage that gets delayed) of each delay
    /// line.
    delays: Vec<(usize, Probe)>,
    /// Delay line and the voltage that sweeps its time, for each swept one.
    sweeps: Vec<(usize, Probe)>,
    /// Element index of each periodic source.
    waves: Vec<usize>,
    /// What each element lets a control act on, if anything.
    targets: Vec<Option<Target>>,
    output: Probe,
}

impl Layout {
    fn new(net: &Netlist) -> Layout {
        let mut n = net.nodes.len() - 1;
        let mut l = Layout {
            n: 0,
            branch: vec![None; net.elements.len()],
            devices: Vec::new(),
            ports: Vec::new(),
            diodes: Vec::new(),
            states: Vec::new(),
            sections: Vec::new(),
            delays: Vec::new(),
            sweeps: Vec::new(),
            waves: Vec::new(),
            targets: vec![None; net.elements.len()],
            output: Probe::between(net.output.0, net.output.1),
        };
        let fixed = fixed_nodes(net);
        for (ei, e) in net.elements.iter().enumerate() {
            let nd = &e.nodes;
            match e.kind {
                Kind::VSource { .. } | Kind::Vcvs { .. } => {
                    l.branch[ei] = Some(n);
                    n += 1;
                }
                Kind::ISource { .. } => {}
                Kind::Inductor { .. } => {
                    l.branch[ei] = Some(n);
                    l.states.push((
                        ei,
                        Probe {
                            pos: Some(n),
                            neg: None,
                        },
                    ));
                    n += 1;
                }
                Kind::Capacitor { .. } => l.states.push((ei, Probe::between(nd[0], nd[1]))),
                Kind::Diode(model) => {
                    // The junction is between the anode inside the series
                    // resistance and the cathode. A diode back to back with
                    // an earlier one shares its port: one unknown for the
                    // pair instead of two.
                    let reversed = Probe::between(nd[1], nd[2]);
                    let mate = l.devices.iter_mut().find(|(device, at)| {
                        matches!(device, Device::Diode(_)) && l.ports[*at] == reversed
                    });
                    // Or a diode from a node this one shares, the other
                    // ends of both held at fixed voltages: a clamp's two
                    // diodes to two rails. The current the pair sends into
                    // one rail rather than the other only changes what the
                    // rails' ideal sources carry, which nothing reads.
                    let (p2, q2) = (nd[2], nd[1]);
                    let clamp = || {
                        l.diodes
                            .iter()
                            .enumerate()
                            .find_map(|(slot, &(di, p1, q1))| {
                                let (a, b) = if q2 == p1 {
                                    (q1, p2)
                                } else if p2 == q1 {
                                    (q2, p1)
                                } else {
                                    return None;
                                };
                                if a == b {
                                    return None;
                                }
                                Some((slot, di, fixed[a]? - fixed[b]?))
                            })
                    };
                    match (mate, clamp()) {
                        (Some((device, _)), _) => *device = device.with_reverse_diode(model),
                        (None, Some((slot, di, offset))) => {
                            let (device, _) = &mut l.devices[di];
                            *device = device.with_clamp_diode(model, offset);
                            l.diodes.swap_remove(slot);
                        }
                        (None, None) => {
                            l.diodes.push((l.devices.len(), p2, q2));
                            l.devices.push((Device::diode(model), l.ports.len()));
                            l.ports.push(Probe::between(nd[2], nd[1]));
                        }
                    }
                }
                Kind::Mosfet(model) => {
                    let (d, g, src, bulk) = (nd[0], nd[1], nd[2], nd[3]);
                    let own_bulk = bulk != src;
                    l.devices
                        .push((Device::mosfet(model, own_bulk), l.ports.len()));
                    let mut port = |a: usize, b: usize| {
                        l.ports.push(if model.p_channel {
                            Probe::between(b, a)
                        } else {
                            Probe::between(a, b)
                        });
                    };
                    port(g, src);
                    port(d, src);
                    if own_bulk {
                        port(bulk, src);
                    }
                }
                Kind::Bjt(model) => {
                    // The junctions are between the nodes inside the
                    // resistances; a varying base resistance is a third
                    // port.
                    let (c, b, em) = (nd[3], nd[4], nd[5]);
                    l.devices.push((Device::bjt(model), l.ports.len()));
                    if model.pnp {
                        l.ports.push(Probe::between(em, b));
                        l.ports.push(Probe::between(c, b));
                    } else {
                        l.ports.push(Probe::between(b, em));
                        l.ports.push(Probe::between(b, c));
                    }
                    if model.varying_base() {
                        l.ports.push(if model.pnp {
                            Probe::between(b, nd[1])
                        } else {
                            Probe::between(nd[1], b)
                        });
                    }
                }
                Kind::Jfet(model) => {
                    let (d, g, src) = (nd[0], nd[1], nd[2]);
                    l.devices.push((Device::jfet(model), l.ports.len()));
                    if model.p_channel {
                        l.ports.push(Probe::between(src, g));
                        l.ports.push(Probe::between(d, g));
                    } else {
                        l.ports.push(Probe::between(g, src));
                        l.ports.push(Probe::between(g, d));
                    }
                }
                Kind::Triode(model) => {
                    l.devices.push((Device::Triode(model), l.ports.len()));
                    l.ports.push(Probe::between(nd[1], nd[2]));
                    l.ports.push(Probe::between(nd[0], nd[2]));
                }
                Kind::Pentode(model) => {
                    l.devices.push((Device::Pentode(model), l.ports.len()));
                    l.ports.push(Probe::between(nd[1], nd[3]));
                    l.ports.push(Probe::between(nd[2], nd[3]));
                    l.ports.push(Probe::between(nd[0], nd[3]));
                }
                Kind::Pot { .. } => {
                    let (hi, wiper, lo) = (nd[0], nd[1], nd[2]);
                    let mut mine = Vec::new();
                    if lo != wiper {
                        mine.push((l.sections.len(), true));
                        l.sections.push(Probe::between(lo, wiper));
                    }
                    if hi != wiper {
                        mine.push((l.sections.len(), false));
                        l.sections.push(Probe::between(hi, wiper));
                    }
                    l.targets[ei] = Some(Target::Pot(mine));
                }
                Kind::Delay { range, swept, .. } => {
                    l.branch[ei] = Some(n);
                    n += 1;
                    if range.is_some() {
                        l.targets[ei] = Some(Target::Delay(l.delays.len()));
                    }
                    if swept {
                        l.sweeps
                            .push((l.delays.len(), Probe::between(nd[4], GROUND)));
                    }
                    l.delays.push((ei, Probe::between(nd[2], nd[3])));
                }
                Kind::Resistor { .. } | Kind::Vccs { .. } | Kind::Cccs { .. } => {}
            }
            if let Kind::VSource {
                wave: Some(wave), ..
            }
            | Kind::ISource {
                wave: Some(wave), ..
            } = e.kind
            {
                if wave.range.is_some() {
                    l.targets[ei] = Some(Target::Wave(l.waves.len()));
                }
                l.waves.push(ei);
            }
        }
        l.n = n;
        l
    }

    fn unknown_name(&self, net: &Netlist, k: usize) -> String {
        let nodes = net.nodes.len() - 1;
        if k < nodes {
            return format!("node `{}`", net.nodes[k + 1]);
        }
        match self.branch.iter().position(|b| *b == Some(k)) {
            Some(ei) => format!("the current through `{}`", net.elements[ei].name),
            None => format!("unknown {k}"),
        }
    }
}

/// What a control acts on.
#[derive(Debug, Clone)]
enum Target {
    /// Potentiometer track halves: `(section, is the low half)`.
    Pot(Vec<(usize, bool)>),
    /// A delay line, by index.
    Delay(usize),
    /// A periodic source, by index.
    Wave(usize),
}

/// Dense `n x cols` matrix being assembled.
struct Stamp<'a> {
    data: &'a mut [f64],
    cols: usize,
}

impl Stamp<'_> {
    fn add(&mut self, r: Option<usize>, c: usize, v: f64) {
        if let Some(r) = r {
            self.data[r * self.cols + c] += v;
        }
    }

    fn add2(&mut self, r: Option<usize>, c: Option<usize>, v: f64) {
        if let Some(c) = c {
            self.add(r, c, v);
        }
    }

    /// A conductance `g` between two nodes.
    fn conductance(&mut self, a: Option<usize>, b: Option<usize>, g: f64) {
        self.add2(a, a, g);
        self.add2(b, b, g);
        self.add2(a, b, -g);
        self.add2(b, a, -g);
    }

    /// A branch current `k` flowing from `a` to `b`, and the two node
    /// voltages in the branch's own equation.
    fn branch(&mut self, a: Option<usize>, b: Option<usize>, k: usize) {
        self.add(a, k, 1.0);
        self.add(b, k, -1.0);
        self.add2(Some(k), a, 1.0);
        self.add2(Some(k), b, -1.0);
    }
}

/// One reduced system: the transient one or the DC one.
#[derive(Debug, Clone)]
struct Reduced {
    /// Nonlinear ports.
    m: usize,
    /// Width of the linear drive `z`: states (transient only), input, 1,
    /// what comes out of each delay line, then the value of each periodic
    /// source.
    zc: usize,
    /// Kept rows: ports, state readouts, output, delay line inputs, the
    /// voltages that sweep delay lines.
    nr: usize,
    /// Kept columns: `zc` then the port currents.
    nc: usize,
    /// Potentiometer sections.
    p: usize,
    /// `(nr + p) x (nc + p)` at the nominal potentiometer conductances.
    base: Vec<f64>,
    /// `nr x nc` at the current potentiometer positions.
    f: Vec<f64>,
    /// The same, column by column (`nc x nr`): what a sample reads goes
    /// down a column, which runs over contiguous memory.
    ft: Vec<f64>,
    // Scratch for `update`.
    kpp: Vec<f64>,
    piv: Vec<usize>,
    scale: Vec<f64>,
    y: Vec<f64>,
}

impl Reduced {
    /// Assemble and reduce the circuit. `step` is the companion factor of
    /// the integration rule (see [`Integration::companion`]), or `None` for
    /// the DC system (capacitors open, inductors shorted).
    fn assemble(
        net: &Netlist,
        l: &Layout,
        step: Option<f64>,
        nominal: &[f64],
    ) -> Result<Reduced, Error> {
        let n = l.n;
        let (m, p) = (l.ports.len(), l.sections.len());
        let state_cols = if step.is_some() { l.states.len() } else { 0 };
        let zc = state_cols + 2 + l.delays.len() + l.waves.len();
        let (input_col, one_col, delay_col) = (state_cols, state_cols + 1, state_cols + 2);
        let wave_col = delay_col + l.delays.len();
        let (mut delay, mut wave) = (0, 0);
        let cols = zc + m + p;

        let mut a = vec![0.0; n * n];
        let mut rhs = vec![0.0; n * cols];
        {
            let mut a = Stamp {
                data: &mut a,
                cols: n,
            };
            let mut rhs = Stamp {
                data: &mut rhs,
                cols,
            };
            let mut state = 0;
            for (ei, e) in net.elements.iter().enumerate() {
                let node = |i: usize| e.nodes[i].checked_sub(1);
                match e.kind {
                    Kind::Resistor { r } => a.conductance(node(0), node(1), 1.0 / r),
                    Kind::Capacitor { c } => {
                        match step {
                            Some(k) => {
                                // i = (k C) v - s, with s the history term.
                                a.conductance(node(0), node(1), k * c);
                                rhs.add(node(0), state, 1.0);
                                rhs.add(node(1), state, -1.0);
                            }
                            None => a.conductance(node(0), node(1), GMIN),
                        }
                        state += 1;
                    }
                    Kind::Inductor { l: henries } => {
                        let k = l.branch[ei].unwrap();
                        a.branch(node(0), node(1), k);
                        match step {
                            Some(factor) => {
                                // v - (k L) i = -s
                                a.add(Some(k), k, -factor * henries);
                                rhs.add(Some(k), state, -1.0);
                            }
                            // A short at DC, but not a perfect one: windings
                            // in parallel would leave their share of the
                            // current undetermined.
                            None => a.add(Some(k), k, -DC_WINDING_RESISTANCE),
                        }
                        state += 1;
                    }
                    Kind::VSource { dc, wave: shape } => {
                        let k = l.branch[ei].unwrap();
                        a.branch(node(0), node(1), k);
                        match shape {
                            Some(_) => {
                                rhs.add(Some(k), wave_col + wave, 1.0);
                                wave += 1;
                            }
                            None => rhs.add(Some(k), one_col, dc),
                        }
                        if ei == net.input {
                            rhs.add(Some(k), input_col, 1.0);
                        }
                    }
                    Kind::ISource { dc, wave: shape } => {
                        let (col, amps) = match shape {
                            Some(_) => {
                                wave += 1;
                                (wave_col + wave - 1, 1.0)
                            }
                            None => (one_col, dc),
                        };
                        rhs.add(node(0), col, -amps);
                        rhs.add(node(1), col, amps);
                    }
                    Kind::Vccs { g } => {
                        a.add2(node(0), node(2), g);
                        a.add2(node(0), node(3), -g);
                        a.add2(node(1), node(2), -g);
                        a.add2(node(1), node(3), g);
                    }
                    Kind::Vcvs { gain } => {
                        let k = l.branch[ei].unwrap();
                        a.branch(node(0), node(1), k);
                        a.add2(Some(k), node(2), -gain);
                        a.add2(Some(k), node(3), gain);
                    }
                    Kind::Cccs { gain, control } => {
                        let k = l.branch[control].unwrap();
                        a.add(node(0), k, gain);
                        a.add(node(1), k, -gain);
                    }
                    Kind::Jfet(_) => {
                        a.conductance(node(1), node(2), GMIN);
                        a.conductance(node(1), node(0), GMIN);
                    }
                    // Tubes have no junction, hence no GMIN.
                    Kind::Triode(_) | Kind::Pentode(_) => {}
                    Kind::Diode(m) => {
                        a.conductance(node(2), node(1), GMIN);
                        if m.rs > 0.0 {
                            a.conductance(node(0), node(2), 1.0 / m.rs);
                        }
                    }
                    // Bulk to source and bulk to drain.
                    Kind::Mosfet(_) => {
                        a.conductance(node(3), node(2), GMIN);
                        a.conductance(node(3), node(0), GMIN);
                    }
                    Kind::Bjt(m) => {
                        a.conductance(node(4), node(5), GMIN);
                        a.conductance(node(4), node(3), GMIN);
                        for (outer, inner, r) in [(0, 3, m.rc), (2, 5, m.re)] {
                            if r > 0.0 {
                                a.conductance(node(outer), node(inner), 1.0 / r);
                            }
                        }
                        // A varying base resistance is `rb` here and the
                        // rest in a port of the device.
                        if m.rb > 0.0 {
                            a.conductance(node(1), node(4), 1.0 / m.rb);
                        }
                    }
                    Kind::Delay { .. } => {
                        let k = l.branch[ei].unwrap();
                        a.branch(node(0), node(1), k);
                        match step {
                            // A source whose value comes out of the line.
                            Some(_) => rhs.add(Some(k), delay_col + delay, 1.0),
                            // At rest the line holds what it is fed.
                            None => {
                                a.add2(Some(k), node(2), -1.0);
                                a.add2(Some(k), node(3), 1.0);
                            }
                        }
                        delay += 1;
                    }
                    // Stamped below, one conductance per track half.
                    Kind::Pot { .. } => {}
                }
            }
            for (s, &g) in l.sections.iter().zip(nominal) {
                a.conductance(s.pos, s.neg, g);
            }
            // A current `i` through a port leaves its positive node.
            for (j, port) in l.ports.iter().chain(&l.sections).enumerate() {
                rhs.add(port.pos, zc + j, -1.0);
                rhs.add(port.neg, zc + j, 1.0);
            }
        }

        let mut piv = vec![0; n];
        let mut scale = vec![0.0; n];
        lu_factor(&mut a, n, &mut piv, &mut scale).map_err(|k| {
            Error::Singular(format!(
                "{} is not determined{}",
                l.unknown_name(net, k),
                if step.is_some() {
                    ""
                } else {
                    " at DC (is there a DC path to ground?)"
                }
            ))
        })?;
        lu_solve(&a, n, &piv, &mut rhs, cols);

        let nr = m + l.states.len() + 1 + l.delays.len() + l.sweeps.len();
        let probes: Vec<Probe> = l
            .ports
            .iter()
            .copied()
            .chain(l.states.iter().map(|s| s.1))
            .chain([l.output])
            .chain(l.delays.iter().map(|d| d.1))
            .chain(l.sweeps.iter().map(|s| s.1))
            .chain(l.sections.iter().copied())
            .collect();
        let mut base = vec![0.0; (nr + p) * cols];
        for (r, probe) in probes.iter().enumerate() {
            for c in 0..cols {
                let pos = probe.pos.map_or(0.0, |i| rhs[i * cols + c]);
                let neg = probe.neg.map_or(0.0, |i| rhs[i * cols + c]);
                base[r * cols + c] = pos - neg;
            }
        }

        let nc = zc + m;
        let mut reduced = Reduced {
            m,
            zc,
            nr,
            nc,
            p,
            base,
            f: vec![0.0; nr * nc],
            ft: vec![0.0; nc * nr],
            kpp: vec![0.0; p * p],
            piv: vec![0; p],
            scale: vec![0.0; p],
            y: vec![0.0; p * nc],
        };
        let zero = vec![0.0; p];
        reduced.update(&zero);
        Ok(reduced)
    }

    /// Recompute `f` for potentiometer conductances `nominal + dg`
    /// (Woodbury identity on the reduced system). Allocation-free. Returns
    /// `false`, leaving `f` untouched, if the correction is singular.
    fn update(&mut self, dg: &[f64]) -> bool {
        let (nr, nc, p) = (self.nr, self.nc, self.p);
        let cols = nc + p;
        if p > 0 {
            // (I - Kpp dG) Y = [rows of the potentiometer ports]
            for i in 0..p {
                for j in 0..p {
                    let k = self.base[(nr + i) * cols + nc + j];
                    self.kpp[i * p + j] = f64::from(u8::from(i == j)) - k * dg[j];
                }
                self.y[i * nc..(i + 1) * nc]
                    .copy_from_slice(&self.base[(nr + i) * cols..(nr + i) * cols + nc]);
            }
            if lu_factor(&mut self.kpp, p, &mut self.piv, &mut self.scale).is_err() {
                return false;
            }
            lu_solve(&self.kpp, p, &self.piv, &mut self.y, nc);
        }
        for r in 0..nr {
            let row = &self.base[r * cols..(r + 1) * cols];
            let out = &mut self.f[r * nc..(r + 1) * nc];
            out.copy_from_slice(&row[..nc]);
            for j in 0..p {
                let w = row[nc + j] * dg[j];
                if w != 0.0 {
                    for (o, y) in out.iter_mut().zip(&self.y[j * nc..(j + 1) * nc]) {
                        *o += w * y;
                    }
                }
            }
        }
        for r in 0..nr {
            for c in 0..nc {
                self.ft[c * nr + r] = self.f[r * nc + c];
            }
        }
        true
    }

    #[inline]
    fn row(&self, r: usize) -> &[f64] {
        &self.f[r * self.nc..(r + 1) * self.nc]
    }

    /// Rows `rows` of column `c`.
    #[inline]
    fn column(&self, c: usize, rows: std::ops::Range<usize>) -> &[f64] {
        let at = c * self.nr;
        &self.ft[at + rows.start..at + rows.end]
    }

    /// `out[k] = row(rows.start + k)[columns] . x`, every row at once: a
    /// fused multiply-add for each column, in their order, from zero.
    #[inline]
    fn product(
        &self,
        rows: std::ops::Range<usize>,
        columns: std::ops::Range<usize>,
        x: &[f64],
        out: &mut [f64],
    ) {
        out.fill(0.0);
        self.accumulate::<false>(rows, columns, x, out);
    }

    /// `out[k] += row(rows.start + k)[columns] . x` (`-=` when `MINUS`):
    /// for each row, a fused multiply-add for each column, in their order.
    /// Rows go eight at a time, kept in registers while the columns go by,
    /// then four, two and one.
    #[inline]
    fn accumulate<const MINUS: bool>(
        &self,
        rows: std::ops::Range<usize>,
        columns: std::ops::Range<usize>,
        x: &[f64],
        out: &mut [f64],
    ) {
        let out = &mut out[..rows.len()];
        let x = &x[..columns.len()];
        let mut done = 0;
        done += self.accumulate_pairs::<4, MINUS>(rows.start, &columns, x, &mut out[done..]);
        done += self.accumulate_pairs::<2, MINUS>(rows.start + done, &columns, x, &mut out[done..]);
        done += self.accumulate_pairs::<1, MINUS>(rows.start + done, &columns, x, &mut out[done..]);
        // The row left over of an odd number.
        if let Some(out) = out.get_mut(done) {
            let r = rows.start + done;
            for (c, &x) in columns.zip(x) {
                let f = self.ft[c * self.nr + r];
                *out = if MINUS { -f } else { f }.fused(x, *out);
            }
        }
    }

    /// [`accumulate`](Reduced::accumulate) on the whole groups of `N` pairs
    /// of rows of `out`, from row `first`. Returns the rows done.
    #[inline(always)]
    fn accumulate_pairs<const N: usize, const MINUS: bool>(
        &self,
        first: usize,
        columns: &std::ops::Range<usize>,
        x: &[f64],
        out: &mut [f64],
    ) -> usize {
        let mut r = first;
        for group in out.as_chunks_mut::<2>().0.as_chunks_mut::<N>().0 {
            let mut acc: [Pair; N] = std::array::from_fn(|i| Pair::new(group[i]));
            for (c, &x) in columns.clone().zip(x) {
                let at = c * self.nr + r;
                let f = &self.ft[at..at + 2 * N].as_chunks::<2>().0[..N];
                let x = Pair::splat(x);
                for (acc, &f) in acc.iter_mut().zip(f) {
                    let f = Pair::new(f);
                    *acc = if MINUS {
                        f.taken_from(x, *acc)
                    } else {
                        f.fused(x, *acc)
                    };
                }
            }
            *group = acc.map(Pair::get);
            r += 2 * N;
        }
        r - first
    }
}

#[inline]
fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Scratch space of the Newton solve.
#[derive(Debug, Clone)]
struct Newton {
    p: Vec<f64>,
    /// The Jacobian `J`, `m x m`, column by column, then its LU factors.
    jac: Vec<f64>,
    /// The row exchanges of the factorisation.
    piv: Vec<usize>,
    /// `-g`, then the Newton step.
    delta: Vec<f64>,
    /// `d i[c] / d v[c]` of each port.
    own: Vec<f64>,
    /// `d i[partner[c][k]] / d v[c]`: what a port's voltage does to the
    /// other ports of its device. Zero in unused slots.
    cross: Vec<[f64; 2]>,
    /// The other ports of the port's device; unused slots hold the port
    /// itself.
    partner: Vec<[usize; 2]>,
    /// How many of a port's `partner` slots are used.
    partners: Vec<usize>,
    previous: Vec<f64>,
    /// Whether `jac` and `piv` hold the factors of the Jacobian of the
    /// system being solved at the port voltages `factored_at`, the solve
    /// that made them having converged. Moving a control or solving the
    /// operating point changes the system, and clears it.
    factored: bool,
    factored_at: Vec<f64>,
    iterations: u64,
    /// Jacobians factored, for the tests.
    factorizations: u64,
    /// The learned law of each device, if it has been given one (see
    /// [`Processor::set_micro`]), indexed like the devices.
    micro: Vec<Option<Learned>>,
    /// Evaluations where a learned law was switched on but the ports were
    /// outside the box it is trusted in, so the analytic law answered.
    micro_outside: u64,
}

/// A network standing for a device's law, and whether it is the one in use.
#[derive(Debug, Clone)]
struct Learned {
    net: MicroNet,
    on: bool,
}

impl Newton {
    fn new(m: usize, devices: &[(Device, usize)]) -> Newton {
        let mut partner: Vec<[usize; 2]> = (0..m).map(|c| [c, c]).collect();
        let mut partners = vec![0; m];
        for &(device, at) in devices {
            let d = device.ports();
            for c in 0..d {
                partners[at + c] = d - 1;
                let others = (0..d).filter(|&r| r != c);
                for (slot, r) in others.enumerate() {
                    partner[at + c][slot] = at + r;
                }
            }
        }
        Newton {
            p: vec![0.0; m],
            jac: vec![0.0; m * m],
            piv: vec![0; m],
            delta: vec![0.0; m],
            own: vec![0.0; m],
            cross: vec![[0.0; 2]; m],
            partner,
            partners,
            previous: vec![0.0; m],
            factored: false,
            factored_at: vec![0.0; m],
            iterations: 0,
            factorizations: 0,
            micro: devices.iter().map(|_| None).collect(),
            micro_outside: 0,
        }
    }
}

/// What the devices that store charge need to turn it into a current: the
/// companion factor of the integration rule and, for each port, the history
/// term of its charge. A port's current is then `factor q(v) - history` on
/// top of its static one.
#[derive(Clone, Copy)]
struct Storage<'a> {
    factor: f64,
    history: &'a [f64],
}

/// Evaluate every device at port voltages `v`: port currents into `cur`,
/// each port's own conductance into `w.own` and the conductances it induces
/// in the other ports of its device into `w.cross`. Without `storage` the
/// circuit is at rest and stored charges carry no current.
fn eval_devices(
    devices: &[(Device, usize)],
    v: &[f64],
    cur: &mut [f64],
    w: &mut Newton,
    storage: Option<Storage>,
) {
    let mut j = [0.0; 9];
    for (k, (device, at)) in devices.iter().enumerate() {
        let at = *at;
        let d = device.ports();
        let x = &v[at..at + d];
        let trust = match &w.micro[k] {
            Some(Learned { net, on: true }) => net.trust(x),
            _ => (0.0, [0.0; 3]),
        };
        match (&w.micro[k], trust) {
            (Some(Learned { net, .. }), (1.0, _)) => net.eval(x, &mut cur[at..at + d], &mut j),
            (Some(Learned { net, .. }), (weight, slope)) if weight > 0.0 => {
                // Near the edge of its box: the network handed over to the
                // analytic law, smoothly. i = w n + (1 - w) a, and its slope
                // w dn + (1 - w) da + (n - a) dw.
                let (mut n, mut jn) = ([0.0; 3], [0.0; 9]);
                net.eval(x, &mut n[..d], &mut jn);
                device.eval(x, &mut cur[at..at + d], &mut j);
                for r in 0..d {
                    let a = cur[at + r];
                    cur[at + r] = weight * n[r] + (1.0 - weight) * a;
                    for c in 0..d {
                        let e = 3 * r + c;
                        j[e] = weight * jn[e] + (1.0 - weight) * j[e] + (n[r] - a) * slope[c];
                    }
                }
            }
            (Some(Learned { on: true, .. }), _) => {
                w.micro_outside += 1;
                device.eval(x, &mut cur[at..at + d], &mut j);
            }
            _ => device.eval(x, &mut cur[at..at + d], &mut j),
        }
        if let Some(storage) = storage.filter(|_| device.stores_charge()) {
            let (mut q, mut c) = ([0.0; 3], [0.0; 9]);
            device.charge(&v[at..at + d], &mut q[..d], &mut c);
            for r in 0..d {
                cur[at + r] += storage.factor * q[r] - storage.history[at + r];
                for col in 0..d {
                    j[3 * r + col] += storage.factor * c[3 * r + col];
                }
            }
        }
        for c in 0..d {
            w.own[at + c] = j[3 * c + c];
            let others = (0..d).filter(|&r| r != c);
            for (slot, r) in others.enumerate() {
                w.cross[at + c][slot] = j[3 * r + c];
            }
        }
    }
}

/// One nonlinear solve: the reduced system, its linear drive, the devices
/// and, away from rest, what their stored charges need.
struct Problem<'a> {
    sys: &'a Reduced,
    z: &'a [f64],
    devices: &'a [(Device, usize)],
    storage: Option<Storage<'a>>,
    /// What the linear network drives the ports towards, when given rather
    /// than computed from `z`.
    prediction: Option<&'a [f64]>,
    max_iterations: usize,
    /// Whether the factors left by the previous solve may serve: the
    /// per-sample solves of the transient system, one after the other.
    reuse: bool,
    /// Whether the starting `v` is a guess carried forward from the
    /// solutions before (see [`Processor::guess`]) rather than a solution:
    /// the factors in hand may then take the first step from wherever it
    /// is, a step that only brings the ports nearer and is never the last.
    guess: bool,
}

/// Solve `v = p + K i(v)` for the port voltages, starting from the `v`
/// passed in. On success `cur` holds the port currents at the solution. On
/// failure `v` and `cur` are restored to the starting point.
fn newton(problem: Problem, v: &mut [f64], cur: &mut [f64], w: &mut Newton) -> bool {
    let Problem {
        sys,
        z,
        devices,
        storage,
        prediction,
        max_iterations,
        reuse,
        guess,
    } = problem;
    let (m, zc) = (sys.m, sys.zc);
    if m == 0 {
        return true;
    }
    // Factors of this system already in hand (see `Newton::factored`).
    let mut factored = reuse && w.factored;
    w.factored = false;
    match prediction {
        Some(p) => w.p.copy_from_slice(p),
        None => sys.product(0..m, 0..zc, z, &mut w.p),
    }
    w.previous.copy_from_slice(v);
    for iteration in 0..max_iterations {
        w.iterations += 1;
        eval_devices(devices, v, cur, w, storage);
        // Residual g = v - p - K i, its opposite into `delta`.
        for ((g, v), p) in w.delta.iter_mut().zip(&*v).zip(&w.p) {
            *g = v - p;
        }
        sys.accumulate::<true>(0..m, zc..zc + m, cur, &mut w.delta);
        for g in &mut w.delta {
            *g = -*g;
        }
        // The Jacobian is factored again unless the factors in hand were
        // made within the tolerance of where the ports now are: the step
        // they give is then Newton's to within a part in `TOLERANCE`
        // over the scale on which a device's slope changes, a solution
        // closer than the tolerance itself guarantees. Starting from the
        // previous sample's solution, the first step of a sample is
        // usually taken so, with the factors its last step was taken with.
        let near = factored
            && v.iter()
                .zip(&w.factored_at)
                .all(|(v, at)| (v - at).abs() <= TOLERANCE);
        let guiding = factored && guess && iteration == 0 && !near;
        if !near && !guiding {
            jacobian(sys, w);
            if !factor_columns(&mut w.jac, m, &mut w.piv) {
                break;
            }
            factored = true;
            w.factorizations += 1;
            w.factored_at.copy_from_slice(v);
        }
        solve_factored(&w.jac, m, &w.piv, &mut w.delta);
        let step = w.delta.iter().fold(0.0f64, |a, d| a.max(d.abs()));
        if !step.is_finite() {
            break;
        }
        if step < TOLERANCE && !guiding {
            // Take the last step and correct the currents to first order.
            for r in 0..m {
                let (step, partner, cross) = (w.delta[r], w.partner[r], w.cross[r]);
                cur[r] += w.own[r] * step;
                cur[partner[0]] += cross[0] * step;
                cur[partner[1]] += cross[1] * step;
            }
            for (v, d) in v.iter_mut().zip(&w.delta) {
                *v += d;
            }
            w.factored = factored;
            return true;
        }
        for (device, at) in devices {
            for r in *at..*at + device.ports() {
                v[r] = device.limit(r - *at, v[r] + w.delta[r], v[r]);
            }
        }
    }
    v.copy_from_slice(&w.previous);
    eval_devices(devices, v, cur, w, storage);
    false
}

/// `out[r]` from entry `r` of each of the columns `k`: two rows at a time by
/// `two`, the row left over by `one`, which must be the same sum.
#[inline(always)]
fn column_of<const N: usize>(
    out: &mut [f64],
    k: [&[f64]; N],
    one: impl Fn([f64; N]) -> f64,
    two: impl Fn([Pair; N]) -> Pair,
) {
    let rows = out.len();
    let k = k.map(|k| &k[..rows]);
    let with = k.map(|k| k.as_chunks::<2>().0);
    let (pairs, last) = out.as_chunks_mut::<2>();
    for (at, out) in pairs.iter_mut().enumerate() {
        *out = two(std::array::from_fn(|i| Pair::new(with[i][at]))).get();
    }
    if let Some(out) = last.first_mut() {
        *out = one(std::array::from_fn(|i| k[i][rows - 1]));
    }
}

/// The Jacobian `J = I - K di/dv` of the port equations into `w.jac`,
/// column by column, from the conductances `eval_devices` left in `w`.
#[inline]
fn jacobian(sys: &Reduced, w: &mut Newton) {
    let (m, zc) = (sys.m, sys.zc);
    let k = |c: usize| sys.column(zc + c, 0..m);
    for (c, column) in w.jac.chunks_exact_mut(m).enumerate() {
        let (own, cross, partner) = (w.own[c], w.cross[c], w.partner[c]);
        match w.partners[c] {
            0 => column_of(
                column,
                [k(c)],
                |[k]| -(k * own),
                |[k]| k.times(Pair::splat(own)).negated(),
            ),
            1 => column_of(
                column,
                [k(c), k(partner[0])],
                |[k, k0]| -k0.fused(cross[0], k * own),
                |[k, k0]| {
                    k0.fused(Pair::splat(cross[0]), k.times(Pair::splat(own)))
                        .negated()
                },
            ),
            _ => column_of(
                column,
                [k(c), k(partner[0]), k(partner[1])],
                |[k, k0, k1]| -k1.fused(cross[1], k0.fused(cross[0], k * own)),
                |[k, k0, k1]| {
                    let sum = k0.fused(Pair::splat(cross[0]), k.times(Pair::splat(own)));
                    k1.fused(Pair::splat(cross[1]), sum).negated()
                },
            ),
        }
        column[c] += 1.0;
    }
}

/// Scratch for [`step_drive`]: the drive the ports start from and the one
/// they go to, and the one of the current step.
#[derive(Debug, Clone)]
struct DriveSteps {
    from: Vec<f64>,
    to: Vec<f64>,
    at: Vec<f64>,
}

/// Solve a sample that Newton did not solve from the previous sample's
/// solution, by stepping its drive (source stepping, as the operating
/// point does, but within one sample).
///
/// The ports' drive `p` is moved in steps from `from`, the drive for which
/// the starting `v` is an exact solution, to `p` of this sample, each step
/// starting from the solution of the one before; the equation solved at the
/// end is the sample's own, so the answer is the one a direct solve would
/// give if it converged. A direct solve can fail although the solution is
/// near: a device cut off at the start (a triode below its cutoff, whose
/// current and slope are exponentially small there) gives the linearised
/// network no reason to stop, the first step overshoots by tens of volts
/// into the other devices' corners, and Newton cycles between them. Small
/// steps keep every linearisation close to where it is used.
///
/// On success `v` and `cur` hold the solution and `w.p` the sample's drive.
/// On failure they hold the last step that converged.
fn step_drive(
    problem: Problem,
    v: &mut [f64],
    cur: &mut [f64],
    w: &mut Newton,
    steps: &mut DriveSteps,
) -> bool {
    let Problem {
        sys,
        z,
        devices,
        storage,
        ..
    } = problem;
    let (m, zc) = (sys.m, sys.zc);
    // The drive for which `v` solves `v = p + K i(v)` exactly.
    eval_devices(devices, v, cur, w, storage);
    for r in 0..m {
        let row = sys.row(r);
        steps.to[r] = dot(&row[..zc], z);
        steps.from[r] = v[r] - dot(&row[zc..], cur);
    }
    let budget = w.iterations + DRIVE_STEPPING_ITERATIONS;
    let (mut done, mut share) = (0.0f64, DRIVE_FIRST_SHARE);
    while w.iterations < budget {
        let t = (done + share).min(1.0);
        if t == 1.0 {
            steps.at.copy_from_slice(&steps.to);
        } else {
            for r in 0..m {
                steps.at[r] = steps.from[r] + t * (steps.to[r] - steps.from[r]);
            }
        }
        let converged = newton(
            Problem {
                sys,
                z,
                devices,
                storage,
                prediction: Some(&steps.at),
                max_iterations: MAX_ITERATIONS,
                reuse: false,
                guess: false,
            },
            v,
            cur,
            w,
        );
        if converged {
            if t == 1.0 {
                return true;
            }
            done = t;
            share *= 2.0;
        } else {
            share /= 2.0;
            if share < DRIVE_SMALLEST_SHARE {
                break;
            }
        }
    }
    false
}

#[derive(Debug, Clone)]
struct ControlState {
    public: Control,
    /// One member, or several for a gang.
    members: Vec<(ControlKind, Target)>,
}

/// A delay line: a ring of past samples read a fractional number of
/// samples back.
#[derive(Debug, Clone)]
struct DelayLine {
    ring: Vec<f64>,
    /// Where the next sample goes.
    write: usize,
    /// Delay being glided to and delay in effect, in samples.
    target: f64,
    current: f64,
    /// For a swept line: its range in samples, and the factor the sweep
    /// voltage currently applies to the delay.
    range: Option<(f64, f64)>,
    bend: f64,
}

impl DelayLine {
    fn new(longest_seconds: f64, seconds: f64, rate: f64) -> DelayLine {
        let ring = ((longest_seconds * rate).ceil() as usize + 8).next_power_of_two();
        let mut line = DelayLine {
            ring: vec![0.0; ring],
            write: 0,
            target: 0.0,
            current: 0.0,
            range: None,
            bend: 1.0,
        };
        line.set(seconds, rate);
        line.current = line.target;
        line
    }

    /// Ask for a delay. It cannot be shorter than one sample: the circuit
    /// is solved with what the line gives before the line is fed.
    fn set(&mut self, seconds: f64, rate: f64) {
        self.target = (seconds * rate).clamp(1.0, (self.ring.len() - 4) as f64);
    }

    fn fill(&mut self, value: f64) {
        self.ring.fill(value);
        self.current = self.target;
    }

    /// Let `volts` sweep the delay: one volt takes it from one end of its
    /// range to the other, and it stays within the range.
    #[inline]
    fn sweep(&mut self, volts: f64) {
        if let Some((min, max)) = self.range {
            self.bend = (max / min).powf(volts);
        }
    }

    #[inline]
    fn read(&mut self, glide: f64) -> f64 {
        self.current += glide * (self.target - self.current);
        let delay = match self.range {
            Some((min, max)) => (self.current * self.bend).clamp(min, max),
            None => self.current,
        };
        let whole = delay.floor();
        let (i, f) = (whole as usize, delay - whole);
        let mask = self.ring.len() - 1;
        // `write` is the newest sample, which is one sample old by now.
        let back = |k: usize| self.ring[self.write.wrapping_add(1).wrapping_sub(k) & mask];
        if f == 0.0 {
            back(i)
        } else if i >= 2 {
            // Third-order Lagrange through the four samples around the
            // point: flat to well above the audio band, unlike a straight
            // line between two samples.
            let d = 1.0 + f;
            let (a, b, c) = (d - 1.0, d - 2.0, d - 3.0);
            -a * b * c / 6.0 * back(i - 1) + d * b * c / 2.0 * back(i)
                - d * a * c / 2.0 * back(i + 1)
                + d * a * b / 6.0 * back(i + 2)
        } else {
            (1.0 - f) * back(i) + f * back(i + 1)
        }
    }

    #[inline]
    fn write(&mut self, value: f64) {
        let mask = self.ring.len() - 1;
        self.write = (self.write + 1) & mask;
        self.ring[self.write] = value;
    }
}

/// A periodic source: where it is in its period, and how fast it goes.
#[derive(Debug, Clone)]
struct Oscillator {
    shape: Shape,
    /// Fraction of the period done, `0..1`.
    phase: f64,
    /// Periods per sample.
    step: f64,
}

impl Oscillator {
    /// The value now, then one sample forward.
    #[inline]
    fn next(&mut self) -> f64 {
        let value = self.shape.at(self.phase);
        self.phase += self.step;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
        }
        value
    }
}

/// A circuit ready to process audio at one sample rate.
///
/// Built by [`Circuit::build`](crate::Circuit::build). Everything here is
/// real-time safe: no allocation, no locks, no I/O, and a bounded amount of
/// work per sample.
#[derive(Debug, Clone)]
pub struct Processor {
    sample_rate: f64,
    m: usize,
    s: usize,
    devices: Vec<(Device, usize)>,
    transient: Reduced,
    dc: Reduced,
    /// Linear drive: the states, the input sample, 1, the delay outputs,
    /// the periodic sources.
    z: Vec<f64>,
    delays: Vec<DelayLine>,
    /// The delay line each sweep voltage acts on.
    sweeps: Vec<usize>,
    waves: Vec<Oscillator>,
    glide: f64,
    /// The drive of the DC system: input, supplies, unused delay outputs,
    /// the periodic sources as time starts.
    dc_drive: Vec<f64>,
    /// What each delay line is fed at rest.
    rest_tap: Vec<f64>,
    /// The voltage that sweeps each swept delay line, at rest.
    rest_sweep: Vec<f64>,
    /// Companion factor of the integration rule.
    companion: f64,
    /// Whether any device stores charge.
    charged: bool,
    /// History term of the charge on each port, and the charge one sample
    /// back (BDF2 needs two steps of history).
    charge_history: Vec<f64>,
    charge_previous: Vec<f64>,
    next: Vec<f64>,
    integration: Integration,
    /// Companion conductance of each capacitor, resistance of each inductor.
    gain: Vec<f64>,
    /// Previous readout of each state (BDF2 needs two steps of history).
    aux: Vec<f64>,
    v: Vec<f64>,
    cur: Vec<f64>,
    /// Antialiasing (see [`Processor::set_antialiasing`]): whether it is
    /// on, the prediction of the previous sample and the port currents the
    /// network was given then, and scratch.
    antialiasing: bool,
    /// Whether this sample's port currents are given rather than solved.
    imposed: bool,
    predicted: Vec<f64>,
    given: Vec<f64>,
    prediction: Vec<f64>,
    along: Vec<f64>,
    mean: Vec<f64>,
    /// What the drive and what the port currents give each readout (the
    /// rows of the reduced system past the ports), side by side.
    readouts: Vec<f64>,
    /// The port voltages solved at the previous sample, then those of the
    /// sample before it, and whether the second are there (see
    /// [`Processor::guess`]).
    history: Vec<f64>,
    guessing: bool,
    /// Whether the line through the last two solutions came nearer the
    /// solution of the previous sample than the last one alone did.
    line_nearer: bool,
    newton: Newton,
    drive_steps: DriveSteps,
    controls: Vec<ControlState>,
    nominal: Vec<f64>,
    dg: Vec<f64>,
    /// Operating point for the current control positions, if computed.
    rest_valid: bool,
    rest_z: Vec<f64>,
    rest_aux: Vec<f64>,
    rest_v: Vec<f64>,
    rest_cur: Vec<f64>,
    failures: u64,
    /// A network that can stand in for Newton, the control of this
    /// processor each of its inputs reads, their positions, and which of
    /// the two is used.
    surrogate: Option<Surrogate>,
    surrogate_controls: Vec<usize>,
    surrogate_positions: Vec<f64>,
    solver: Solver,
}

impl Processor {
    pub(crate) fn new(
        net: &Netlist,
        sample_rate: f64,
        integration: Integration,
    ) -> Result<Processor, Error> {
        if !(sample_rate.is_finite() && sample_rate > 0.0) {
            return Err(Error::InvalidSampleRate(sample_rate));
        }
        let companion = integration.companion(1.0 / sample_rate);
        let l = Layout::new(net);

        let mut controls = Vec::new();
        let mut nominal = vec![0.0; l.sections.len()];
        let mut delays: Vec<DelayLine> = l
            .delays
            .iter()
            .map(|&(ei, _)| match net.elements[ei].kind {
                Kind::Delay {
                    seconds,
                    range,
                    swept,
                    ..
                } => {
                    let mut line =
                        DelayLine::new(range.map_or(seconds, |r| r.1), seconds, sample_rate);
                    if let (true, Some((min, max))) = (swept, range) {
                        line.set(max, sample_rate);
                        let longest = line.target;
                        line.set(min, sample_rate);
                        line.range = Some((line.target, longest));
                        line.set(seconds, sample_rate);
                        line.current = line.target;
                    }
                    line
                }
                _ => unreachable!("only delay elements own a delay line"),
            })
            .collect();
        let mut waves: Vec<Oscillator> = l
            .waves
            .iter()
            .map(|&ei| match net.elements[ei].kind {
                Kind::VSource {
                    wave: Some(wave), ..
                }
                | Kind::ISource {
                    wave: Some(wave), ..
                } => Oscillator {
                    shape: wave.shape,
                    phase: 0.0,
                    step: wave.hertz / sample_rate,
                },
                _ => unreachable!("only sources with a wave own an oscillator"),
            })
            .collect();
        for (public, elements) in controls_of(net) {
            let members: Vec<(ControlKind, Target)> = elements
                .iter()
                .filter_map(|&ei| {
                    Some((control_of(&net.elements[ei])?.kind, l.targets[ei].clone()?))
                })
                .collect();
            // Every member of a gang starts at the gang's position.
            for (kind, target) in &members {
                match (*kind, target) {
                    (ControlKind::Potentiometer { resistance, taper }, Target::Pot(sections)) => {
                        let (low, high) = pot_halves(resistance, taper, public.value);
                        for &(section, is_low) in sections {
                            nominal[section] = 1.0 / if is_low { low } else { high };
                        }
                    }
                    (
                        ControlKind::DelayTime {
                            min_seconds,
                            max_seconds,
                        },
                        Target::Delay(line),
                    ) => {
                        let seconds =
                            delay_seconds(0.0, Some((min_seconds, max_seconds)), public.value);
                        delays[*line].set(seconds, sample_rate);
                        delays[*line].current = delays[*line].target;
                    }
                    (
                        ControlKind::Rate {
                            min_hertz,
                            max_hertz,
                        },
                        Target::Wave(wave),
                    ) => {
                        let hertz = wave_hertz(0.0, Some((min_hertz, max_hertz)), public.value);
                        waves[*wave].step = hertz / sample_rate;
                    }
                    _ => unreachable!("a control's kind and target are made together"),
                }
            }
            controls.push(ControlState { public, members });
        }

        let transient = Reduced::assemble(net, &l, Some(companion), &nominal)?;
        let nr = transient.nr;
        let dc = Reduced::assemble(net, &l, None, &nominal)?;

        let gain: Vec<f64> = l
            .states
            .iter()
            .map(|&(ei, _)| match net.elements[ei].kind {
                Kind::Capacitor { c } => companion * c,
                Kind::Inductor { l } => companion * l,
                _ => unreachable!("only capacitors and inductors carry state"),
            })
            .collect();

        let (m, s) = (l.ports.len(), l.states.len());
        let mut z = vec![0.0; s + 2 + delays.len() + waves.len()];
        z[s + 1] = 1.0;
        let charged = l.devices.iter().any(|(device, _)| device.stores_charge());
        let mut processor = Processor {
            sample_rate,
            m,
            s,
            newton: Newton::new(m, &l.devices),
            drive_steps: DriveSteps {
                from: vec![0.0; m],
                to: vec![0.0; m],
                at: vec![0.0; m],
            },
            devices: l.devices,
            transient,
            dc,
            rest_z: z.clone(),
            z,
            glide: 1.0 - (-1.0 / (DELAY_GLIDE_SECONDS * sample_rate)).exp(),
            dc_drive: vec![0.0; 2 + delays.len() + waves.len()],
            rest_tap: vec![0.0; delays.len()],
            rest_sweep: vec![0.0; l.sweeps.len()],
            sweeps: l.sweeps.iter().map(|s| s.0).collect(),
            delays,
            waves,
            companion,
            charged,
            charge_history: vec![0.0; m],
            charge_previous: vec![0.0; m],
            next: vec![0.0; s],
            integration,
            gain,
            aux: vec![0.0; s],
            rest_aux: vec![0.0; s],
            v: vec![0.0; m],
            cur: vec![0.0; m],
            antialiasing: false,
            imposed: false,
            predicted: vec![0.0; m],
            given: vec![0.0; m],
            prediction: vec![0.0; m],
            along: vec![0.0; m],
            mean: vec![0.0; m],
            readouts: vec![0.0; 2 * (nr - m)],
            history: vec![0.0; 2 * m],
            guessing: false,
            line_nearer: true,
            dg: vec![0.0; nominal.len()],
            nominal,
            controls,
            rest_valid: false,
            rest_v: vec![0.0; m],
            rest_cur: vec![0.0; m],
            failures: 0,
            surrogate: None,
            surrogate_controls: Vec::new(),
            surrogate_positions: Vec::new(),
            solver: Solver::Newton,
        };
        if !processor.find_rest() {
            return Err(Error::NoOperatingPoint);
        }
        processor.reset();
        processor.newton.iterations = 0;
        Ok(processor)
    }

    /// Solve the DC operating point for the current control positions into
    /// the `rest_*` buffers.
    fn find_rest(&mut self) -> bool {
        if !self.dc.update(&self.dg) {
            return false;
        }
        let iterations = self.newton.iterations;
        // The sources at `share` of their value: the supplies, and the
        // periodic sources where they stand as time starts.
        let first_wave = 2 + self.delays.len();
        let drive = |dc_drive: &mut [f64], waves: &[Oscillator], share: f64| {
            dc_drive.fill(0.0);
            dc_drive[1] = share;
            for (slot, wave) in dc_drive[first_wave..].iter_mut().zip(waves) {
                *slot = share * wave.shape.at_rest();
            }
        };
        drive(&mut self.dc_drive, &self.waves, 1.0);
        self.rest_v.fill(0.0);
        let mut ok = newton(
            Problem {
                sys: &self.dc,
                z: &self.dc_drive,
                devices: &self.devices,
                storage: None,
                prediction: None,
                max_iterations: MAX_DC_ITERATIONS,
                reuse: false,
                guess: false,
            },
            &mut self.rest_v,
            &mut self.rest_cur,
            &mut self.newton,
        );
        if !ok {
            // Source stepping: bring the supplies up gradually, each step
            // starting from the previous solution.
            self.rest_v.fill(0.0);
            for k in 1..=DC_STEPS {
                drive(&mut self.dc_drive, &self.waves, k as f64 / DC_STEPS as f64);
                ok = newton(
                    Problem {
                        sys: &self.dc,
                        z: &self.dc_drive,
                        devices: &self.devices,
                        storage: None,
                        prediction: None,
                        max_iterations: MAX_DC_ITERATIONS,
                        reuse: false,
                        guess: false,
                    },
                    &mut self.rest_v,
                    &mut self.rest_cur,
                    &mut self.newton,
                );
                if !ok {
                    break;
                }
            }
        }
        self.newton.iterations = iterations;
        // The factors in hand are now those of the DC system.
        self.newton.factored = false;
        if !ok {
            return false;
        }
        // At rest a capacitor carries no current and an inductor no
        // voltage, which for both means: history = gain * readout.
        let zc = self.dc.zc;
        let readout = |r: usize| {
            let row = self.dc.row(r);
            dot(&row[..zc], &self.dc_drive) + dot(&row[zc..], &self.rest_cur)
        };
        for k in 0..self.s {
            let at_rest = readout(self.m + k);
            self.rest_z[k] = self.gain[k] * at_rest;
            self.rest_aux[k] = at_rest;
        }
        // A delay line at rest holds, and gives back, what it is fed.
        for d in 0..self.delays.len() {
            let at_rest = readout(self.m + self.s + 1 + d);
            self.rest_tap[d] = at_rest;
            self.rest_z[self.s + 2 + d] = at_rest;
        }
        for k in 0..self.sweeps.len() {
            self.rest_sweep[k] = readout(self.m + self.s + 1 + self.delays.len() + k);
        }
        self.rest_valid = true;
        true
    }

    /// The sample rate this processor was built for.
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// The integration rule this processor was built with.
    pub fn integration(&self) -> Integration {
        self.integration
    }

    /// Number of energy-storing elements (capacitors and inductors).
    pub fn state_count(&self) -> usize {
        self.s
    }

    /// Number of delay lines.
    pub fn delay_line_count(&self) -> usize {
        self.delays.len()
    }

    /// Size of the nonlinear system solved for every sample: one per diode,
    /// two per transistor.
    pub fn nonlinear_port_count(&self) -> usize {
        self.m
    }

    /// The circuit's controls (potentiometers, delay times, oscillator
    /// rates) and their current positions.
    pub fn controls(&self) -> impl ExactSizeIterator<Item = &Control> {
        self.controls.iter().map(|c| &c.public)
    }

    /// Index of the control with this name (ASCII case-insensitive).
    pub fn control_index(&self, name: &str) -> Option<usize> {
        self.controls
            .iter()
            .position(|c| c.public.name.eq_ignore_ascii_case(name))
    }

    /// Whether a control changes the nonlinear problem solved for every
    /// sample, or only the linear network around it.
    ///
    /// The circuit is reduced to `v = p + K i(v)` on its nonlinear ports. A
    /// volume control after the last diode moves `p` and the output but
    /// leaves `K` alone; a gain control inside a clipping stage changes `K`.
    /// Anything that stands in for the nonlinear solve (a table, a trained
    /// network) only needs the controls for which this is `true`.
    ///
    /// Compares `K` at both ends of the control's travel on a copy of the
    /// processor, so it allocates: not for the audio thread.
    ///
    /// # Panics
    /// If `index` is out of range.
    pub fn control_shapes_nonlinear_solve(&self, index: usize) -> bool {
        let (m, zc) = (self.m, self.transient.zc);
        let port_matrix = |value: f64| -> Vec<f64> {
            let mut copy = self.clone();
            copy.set_control(index, value);
            (0..m)
                .flat_map(|r| copy.transient.row(r)[zc..].to_vec())
                .collect()
        };
        let (low, high) = (port_matrix(0.0), port_matrix(1.0));
        let scale = low.iter().chain(&high).fold(0.0f64, |a, v| a.max(v.abs()));
        low.iter()
            .zip(&high)
            .any(|(a, b)| (a - b).abs() > 1e-9 * scale)
    }

    /// Move a control. `value` is clamped to `0..=1`.
    ///
    /// Real-time safe and cheap. A potentiometer costs a solve the size of
    /// the number of potentiometer halves and is a step change: ramp the
    /// value yourself if the circuit passes DC through it. A delay time
    /// glides to its new value by itself, and an oscillator carries on from
    /// where it is in its period.
    ///
    /// # Panics
    /// If `index` is out of range.
    pub fn set_control(&mut self, index: usize, value: f64) {
        let value = if value.is_nan() {
            return;
        } else {
            value.clamp(0.0, 1.0)
        };
        let control = &mut self.controls[index];
        if control.public.value == value {
            return;
        }
        let previous = control.public.value;
        control.public.value = value;
        let mut touches_circuit = false;
        for (kind, target) in &control.members {
            match (*kind, target) {
                (
                    ControlKind::DelayTime {
                        min_seconds,
                        max_seconds,
                    },
                    Target::Delay(line),
                ) => {
                    // The circuit is untouched: only where the line is read
                    // moves.
                    let seconds = delay_seconds(0.0, Some((min_seconds, max_seconds)), value);
                    self.delays[*line].set(seconds, self.sample_rate);
                }
                (
                    ControlKind::Rate {
                        min_hertz,
                        max_hertz,
                    },
                    Target::Wave(wave),
                ) => {
                    let hertz = wave_hertz(0.0, Some((min_hertz, max_hertz)), value);
                    self.waves[*wave].step = hertz / self.sample_rate;
                }
                _ => touches_circuit = true,
            }
        }
        if !touches_circuit {
            return;
        }
        Self::apply(control, &self.nominal, &mut self.dg);
        if !self.transient.update(&self.dg) {
            // Cannot happen for a circuit that was solvable when built, but
            // never leave the matrices and the reported value out of step.
            control.public.value = previous;
            Self::apply(control, &self.nominal, &mut self.dg);
            return;
        }
        self.rest_valid = false;
        self.newton.factored = false;
    }

    fn apply(control: &ControlState, nominal: &[f64], dg: &mut [f64]) {
        for (kind, target) in &control.members {
            let (ControlKind::Potentiometer { resistance, taper }, Target::Pot(sections)) =
                (*kind, target)
            else {
                continue;
            };
            let (low, high) = pot_halves(resistance, taper, control.public.value);
            for &(section, is_low) in sections {
                dg[section] = 1.0 / if is_low { low } else { high } - nominal[section];
            }
        }
    }

    /// Antialiasing: take the nonlinear devices' currents as their mean
    /// over each sample interval instead of their value at its end
    /// (first-order antiderivative antialiasing). Experimental; not applied
    /// to circuits whose devices store charge.
    ///
    /// The linear network drives each nonlinear port towards a voltage that
    /// moves smoothly from one sample to the next, while the current the
    /// devices answer with is a sharp function of it: taken once a sample,
    /// that current has harmonics past half the sample rate, which fold
    /// back into the audible band. Its mean over the interval, the drive
    /// taken to move in a straight line between two samples, has far fewer.
    /// The mean is taken by solving the ports at four points of the
    /// interval, so a sample costs about four nonlinear solves.
    ///
    /// The trapezoidal rule integrates what the devices do over an interval
    /// as the mean of their currents at its two ends; the network is given
    /// `2 mean - (what it was given last sample)` so that this mean is the
    /// one over the interval. A device that behaves linearly is left
    /// exactly as without antialiasing. Only meant for the trapezoidal
    /// rule. Real-time safe; takes effect on the next sample.
    pub fn set_antialiasing(&mut self, on: bool) {
        self.antialiasing = on;
    }

    /// Return to the circuit's resting state (its DC operating point at the
    /// current control positions), as if it had been powered and silent
    /// forever.
    pub fn reset(&mut self) {
        if !self.rest_valid && !self.find_rest() {
            // Keep the last operating point that was found.
            self.failures += 1;
        }
        self.z.copy_from_slice(&self.rest_z);
        for (line, &tap) in self.delays.iter_mut().zip(&self.rest_tap) {
            line.fill(tap);
        }
        for (&line, &volts) in self.sweeps.iter().zip(&self.rest_sweep) {
            self.delays[line].sweep(volts);
        }
        for wave in &mut self.waves {
            wave.phase = 0.0;
        }
        self.aux.copy_from_slice(&self.rest_aux);
        self.guessing = false;
        self.v.copy_from_slice(&self.rest_v);
        self.cur.copy_from_slice(&self.rest_cur);
        // At rest the ports sit where the network drives them.
        self.given.copy_from_slice(&self.rest_cur);
        for r in 0..self.m {
            let row = self.transient.row(r);
            let zc = self.transient.zc;
            self.predicted[r] = self.rest_v[r] - dot(&row[zc..], &self.rest_cur);
        }
        if self.charged {
            // A charge at rest carries no current: its history is all of
            // what the integration rule subtracts.
            for &(device, at) in &self.devices {
                if device.stores_charge() {
                    let d = device.ports();
                    let (mut q, mut c) = ([0.0; 3], [0.0; 9]);
                    device.charge(&self.v[at..at + d], &mut q[..d], &mut c);
                    for r in 0..d {
                        self.charge_history[at + r] = self.companion * q[r];
                        self.charge_previous[at + r] = q[r];
                    }
                }
            }
        }
    }

    /// Process one sample. `1.0` at the input is 1 V across the input
    /// source, and the output is the output voltage in volts.
    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let (m, s) = (self.m, self.s);
        let zc = self.transient.zc;
        self.z[s] = f64::from(input);
        let first_wave = s + 2 + self.delays.len();
        for (out, line) in self.z[s + 2..first_wave].iter_mut().zip(&mut self.delays) {
            *out = line.read(self.glide);
        }
        for (out, wave) in self.z[first_wave..].iter_mut().zip(&mut self.waves) {
            *out = wave.next();
        }
        if self.imposed {
            self.given.copy_from_slice(&self.cur);
            self.guessing = false;
        } else if self.solver == Solver::Surrogate && self.surrogate.is_some() {
            // The previous solution into `history`, as `guess` keeps it on
            // the Newton path: a surrogate that reads it must find it there.
            self.history[..self.m].copy_from_slice(&self.v);
            self.surrogate_solve();
            // Newton, if it takes over, starts from here, with no line to
            // carry on along.
            self.guessing = false;
            self.predicted.copy_from_slice(&self.prediction);
            self.given.copy_from_slice(&self.cur);
        } else if self.antialiasing && !self.charged {
            self.solve_averaged();
            self.guessing = false;
        } else {
            let had_before = self.guessing;
            let mut guess = self.guess();
            if self.solver == Solver::Guided && self.surrogate.is_some() {
                self.surrogate_solve();
                guess = true;
            }
            let storage = self.charged.then_some(Storage {
                factor: self.companion,
                history: &self.charge_history,
            });
            let problem = |guess| Problem {
                sys: &self.transient,
                z: &self.z,
                devices: &self.devices,
                storage,
                prediction: None,
                max_iterations: MAX_ITERATIONS,
                reuse: true,
                guess,
            };
            let mut solved = newton(problem(guess), &mut self.v, &mut self.cur, &mut self.newton);
            if !solved && guess {
                // From the previous solution, as if there were no guess.
                self.v.copy_from_slice(&self.history[..self.m]);
                solved = newton(problem(false), &mut self.v, &mut self.cur, &mut self.newton);
            }
            if !solved
                && !step_drive(
                    problem(false),
                    &mut self.v,
                    &mut self.cur,
                    &mut self.newton,
                    &mut self.drive_steps,
                )
            {
                self.failures += 1;
            }
            let (last, before) = self.history.split_at_mut(self.m);
            if had_before {
                let (mut held, mut carried) = (0.0f64, 0.0f64);
                for ((v, last), before) in self.v.iter().zip(&*last).zip(&*before) {
                    held = held.max((v - last).abs());
                    carried = carried.max((v - (2.0 * last - before)).abs());
                }
                self.line_nearer = carried < held;
            }
            // The previous solution becomes the one before.
            before.copy_from_slice(last);
            self.guessing = true;
            self.predicted.copy_from_slice(&self.newton.p);
            self.given.copy_from_slice(&self.cur);
        }
        if self.charged {
            self.store_charges();
        }
        // Every readout, state, output, delay line inputs and sweeps, at
        // once: what the drive gives plus what the port currents give.
        let (rows, nr) = (m..self.transient.nr, self.transient.nr - m);
        let (from_drive, from_ports) = self.readouts.split_at_mut(nr);
        self.transient
            .product(rows.clone(), 0..zc, &self.z, from_drive);
        self.transient
            .product(rows, zc..zc + m, &self.cur, from_ports);
        for (a, b) in from_drive.iter_mut().zip(&*from_ports) {
            *a += b;
        }
        let readout = &self.readouts[..nr];
        for k in 0..s {
            self.next[k] = match self.integration {
                Integration::Trapezoidal => 2.0 * self.gain[k] * readout[k] - self.z[k],
                Integration::Bdf2 => {
                    let previous = std::mem::replace(&mut self.aux[k], readout[k]);
                    self.gain[k] * (4.0 * readout[k] - previous) / 3.0
                }
            };
        }
        let output = readout[s];
        for (line, &fed) in self.delays.iter_mut().zip(&readout[s + 1..]) {
            line.write(fed);
        }
        // A swept line is read next sample where this sample's voltage
        // puts it.
        let swept = &readout[s + 1 + self.delays.len()..];
        for (&line, &volts) in self.sweeps.iter().zip(swept) {
            self.delays[line].sweep(volts);
        }
        self.z[..s].copy_from_slice(&self.next);
        output as f32
    }

    /// The port currents the surrogate gives for this sample, and the port
    /// voltages they make: `v = p + K i`.
    fn surrogate_solve(&mut self) {
        let (m, zc) = (self.m, self.transient.zc);
        self.transient
            .product(0..m, 0..zc, &self.z, &mut self.prediction);
        for (position, &control) in self
            .surrogate_positions
            .iter_mut()
            .zip(&self.surrogate_controls)
        {
            *position = self.controls[control].public.value;
        }
        let mut jumps = false;
        if let Some(surrogate) = self.surrogate.as_mut() {
            jumps = surrogate.jumps();
            surrogate.evaluate(
                &self.prediction,
                &self.surrogate_positions,
                &self.history[..m],
                &mut self.cur,
            );
        }
        if jumps {
            // The network gave the jumps of the port voltages.
            for r in 0..m {
                self.v[r] = self.history[r] + self.cur[r];
            }
            if self.solver == Solver::Surrogate {
                // Taken as it is, the sample needs the port currents too:
                // the devices' own, at the voltages the network gave.
                eval_devices(
                    &self.devices,
                    &self.v,
                    &mut self.cur,
                    &mut self.newton,
                    None,
                );
            }
        } else {
            for r in 0..m {
                self.v[r] = self.prediction[r] + dot(&self.transient.row(r)[zc..zc + m], &self.cur);
            }
        }
    }

    /// Where Newton starts this sample: the previous solution carried on
    /// along the line through the one before it, the change of the last
    /// sample repeated. A signal moves little in a sample, and that little
    /// smoothly, so this is nearer the solution than the previous one is
    /// and fewer steps reach it; Newton's own steps decide where they land.
    /// Not so when the ports turn sharply from one sample to the next, a
    /// bright note clipped hard: the line then overshoots, and Newton starts
    /// from the previous solution as long as the line would have landed
    /// further from the last solution than that one did. Keeps the previous
    /// solution in `history`. Returns whether `v` is such a guess (not on
    /// the first sample after a reset).
    fn guess(&mut self) -> bool {
        let (last, before) = self.history.split_at_mut(self.m);
        last.copy_from_slice(&self.v);
        if !self.guessing || !self.line_nearer {
            return false;
        }
        for ((v, last), before) in self.v.iter_mut().zip(&*last).zip(&*before) {
            *v = 2.0 * last - before;
        }
        true
    }

    /// The nonlinear solve with antialiasing: see
    /// [`set_antialiasing`](Processor::set_antialiasing).
    fn solve_averaged(&mut self) {
        let (m, zc) = (self.m, self.transient.zc);
        for r in 0..m {
            self.prediction[r] = dot(&self.transient.row(r)[..zc], &self.z);
        }
        self.mean.fill(0.0);
        for (t, weight) in AVERAGING {
            for r in 0..m {
                let start = self.predicted[r];
                self.along[r] = start + t * (self.prediction[r] - start);
            }
            if !newton(
                Problem {
                    sys: &self.transient,
                    z: &self.z,
                    devices: &self.devices,
                    storage: None,
                    prediction: Some(&self.along),
                    max_iterations: MAX_ITERATIONS,
                    reuse: false,
                    guess: false,
                },
                &mut self.v,
                &mut self.cur,
                &mut self.newton,
            ) {
                self.failures += 1;
            }
            for (mean, i) in self.mean.iter_mut().zip(&self.cur) {
                *mean += weight * i;
            }
        }
        if std::env::var_os("ROBINE_ADAA_PSEUDO").is_some() {
            for r in 0..m {
                self.cur[r] = 2.0 * self.mean[r] - self.given[r];
            }
        } else {
            self.cur.copy_from_slice(&self.mean);
        }
        self.given.copy_from_slice(&self.cur);
        self.predicted.copy_from_slice(&self.prediction);
    }

    /// The reduced linear system, for tools that stand in for the
    /// nonlinear solve. Experimental.
    ///
    /// With `z` the drive (states, input, 1, delay outputs, periodic
    /// sources) and `i` the port currents, row `r` of `matrix` gives
    /// `matrix[r] . [z, i]`: the port predictions for rows `0..ports` (the
    /// port voltages are those plus `K i`, `K` being the current columns),
    /// then each state's readout, then the output. A trapezoidal state
    /// moves on as `next = 2 gain readout - state`.
    #[doc(hidden)]
    pub fn linear_system(&self) -> LinearSystem {
        let (m, s, zc, nc) = (self.m, self.s, self.transient.zc, self.transient.nc);
        LinearSystem {
            ports: m,
            states: s,
            drive: zc,
            matrix: self.transient.f[..(m + s + 1) * nc].to_vec(),
            gain: self.gain.clone(),
            rest: self.rest_z.clone(),
            rest_currents: self.rest_cur.clone(),
        }
    }

    /// What the linear network drives each nonlinear port towards for the
    /// next sample, if `input` is the next input sample: the port voltages
    /// with no port current. Experimental, for tools that stand in for the
    /// nonlinear solve; circuits with delay lines or periodic sources are
    /// not supported.
    #[doc(hidden)]
    pub fn port_drive(&mut self, input: f32) -> &[f64] {
        let zc = self.transient.zc;
        self.z[self.s] = f64::from(input);
        for r in 0..self.m {
            self.prediction[r] = dot(&self.transient.row(r)[..zc], &self.z);
        }
        &self.prediction
    }

    /// The current through each nonlinear port at the last sample, as the
    /// network was given it. Experimental, for measuring tools.
    #[doc(hidden)]
    pub fn port_currents(&self) -> &[f64] {
        &self.cur
    }

    /// Process one sample with the nonlinear ports' currents imposed
    /// instead of solved for: what a stand-in for the nonlinear solve (a
    /// trained model, a recording) would do. Experimental, for measuring
    /// tools; circuits whose devices store charge are not supported.
    ///
    /// # Panics
    /// If `currents` is not one value per port.
    #[doc(hidden)]
    pub fn process_sample_with_currents(&mut self, input: f32, currents: &[f64]) -> f32 {
        let saved = std::mem::replace(&mut self.imposed, true);
        self.cur.copy_from_slice(currents);
        let output = self.process_sample(input);
        self.imposed = saved;
        output
    }

    /// Give the processor a network to stand in for Newton, to be chosen
    /// with [`set_solver`](Processor::set_solver). Allocates: not for the
    /// audio thread. The solver in use does not change.
    ///
    /// # Errors
    /// If the network is not for this circuit: another number of nonlinear
    /// ports, a control this circuit does not have, or a circuit whose
    /// devices store charge or that has delay lines or periodic sources
    /// (the drive of the ports would not tell the whole sample).
    pub fn set_surrogate(&mut self, surrogate: Surrogate) -> Result<(), Error> {
        let refuse = |m: String| Err(Error::Unsupported(format!("surrogate: {m}")));
        if surrogate.ports() != self.m {
            return refuse(format!(
                "it is for {} nonlinear ports, this circuit has {}",
                surrogate.ports(),
                self.m
            ));
        }
        if self.charged || !self.delays.is_empty() || !self.waves.is_empty() {
            return refuse(
                "a circuit whose devices store charge, or with a delay line or a periodic source, \
                 is not supported"
                    .into(),
            );
        }
        let mut controls = Vec::with_capacity(surrogate.controls().len());
        for name in surrogate.controls() {
            match self.control_index(name) {
                Some(i) => controls.push(i),
                None => return refuse(format!("this circuit has no control `{name}`")),
            }
        }
        self.surrogate_positions = vec![0.0; controls.len()];
        self.surrogate_controls = controls;
        self.surrogate = Some(surrogate);
        Ok(())
    }

    /// The network in use, if any.
    pub fn surrogate(&self) -> Option<&Surrogate> {
        self.surrogate.as_ref()
    }

    /// Choose what finds the port currents from now on, between one sample
    /// and the next: Newton, Newton started from the network, or the
    /// network alone. Real-time safe. Without a network (see
    /// [`set_surrogate`](Processor::set_surrogate)) only Newton can be
    /// chosen, and `false` is returned for the others.
    ///
    /// Nothing is lost or restarted by switching: the states and the port
    /// voltages carry on, so Newton, switched back to, starts from where the
    /// network had the ports.
    pub fn set_solver(&mut self, solver: Solver) -> bool {
        if solver != Solver::Newton && self.surrogate.is_none() {
            return false;
        }
        self.solver = solver;
        true
    }

    /// The solver in use.
    pub fn solver(&self) -> Solver {
        self.solver
    }

    /// How many devices the circuit has, in netlist order: the index the
    /// per-device calls below take.
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// Where device `k`'s ports start among the circuit's nonlinear ports,
    /// in [`port_voltages`](Processor::port_voltages) and
    /// [`port_currents`](Processor::port_currents).
    ///
    /// # Panics
    /// If `k` is not below [`device_count`](Processor::device_count).
    pub fn device_first_port(&self, k: usize) -> usize {
        self.devices[k].1
    }

    /// The voltages across the nonlinear ports as the last sample left
    /// them.
    pub fn port_voltages(&self) -> &[f64] {
        &self.v
    }

    /// What kind of device number `k` is (`"triode"`, `"diode"`, ...).
    ///
    /// # Panics
    /// If `k` is not below [`device_count`](Processor::device_count).
    pub fn device_kind(&self, k: usize) -> &'static str {
        self.devices[k].0.kind()
    }

    /// How many ports device `k` has (its learned law takes and gives that
    /// many voltages and currents).
    ///
    /// # Panics
    /// If `k` is not below [`device_count`](Processor::device_count).
    pub fn device_ports(&self, k: usize) -> usize {
        self.devices[k].0.ports()
    }

    /// The analytic law of device `k` alone: its port currents at port
    /// voltages `v`, charge storage left out. What a learned law is
    /// trained against and checked against.
    ///
    /// # Panics
    /// If `k` is out of range or `v` and `i` are not as long as its ports.
    pub fn device_law(&self, k: usize, v: &[f64], i: &mut [f64]) {
        let d = self.devices[k].0.ports();
        assert!(
            v.len() == d && i.len() == d,
            "a port voltage and current each"
        );
        self.devices[k].0.eval(v, i, &mut [0.0; 9]);
    }

    /// Give device `k` a learned law, switched on. The analytic law stays
    /// and answers wherever the network is not trusted, outside its box;
    /// see [`set_micro_active`](Processor::set_micro_active) to go back to
    /// it. Not real-time safe (it takes the network's memory); use it
    /// when building the processor.
    ///
    /// # Errors
    /// If `k` is out of range, or the network is not for this kind of
    /// device or has another number of ports.
    pub fn set_micro(&mut self, k: usize, net: MicroNet) -> Result<(), Error> {
        let refuse = |why: String| Err(Error::Unsupported(format!("micro network: {why}")));
        let Some(&(device, _)) = self.devices.get(k) else {
            return refuse(format!("the circuit has no device {k}"));
        };
        if net.ports() != device.ports() {
            return refuse(format!(
                "device {k} has {} ports, the network {}",
                device.ports(),
                net.ports()
            ));
        }
        if net.signature().split_whitespace().next() != Some(device.kind()) {
            return refuse(format!(
                "device {k} is a {}, the network stands for `{}`",
                device.kind(),
                net.signature()
            ));
        }
        self.newton.micro[k] = Some(Learned { net, on: true });
        self.newton.factored = false;
        Ok(())
    }

    /// Take the learned law of device `k` away.
    pub fn clear_micro(&mut self, k: usize) {
        if let Some(slot) = self.newton.micro.get_mut(k) {
            *slot = None;
            self.newton.factored = false;
        }
    }

    /// Switch device `k` between its learned law (`true`) and its analytic
    /// one, between one sample and the next. Real-time safe; nothing
    /// restarts. `false` if it has no learned law.
    pub fn set_micro_active(&mut self, k: usize, on: bool) -> bool {
        match self.newton.micro.get_mut(k) {
            Some(Some(learned)) => {
                learned.on = on;
                self.newton.factored = false;
                true
            }
            _ => false,
        }
    }

    /// Whether device `k` is answered by a learned law right now.
    pub fn micro_active(&self, k: usize) -> bool {
        matches!(
            self.newton.micro.get(k),
            Some(Some(Learned { on: true, .. }))
        )
    }

    /// How many times a switched-on learned law was asked outside the box
    /// it is trusted in, and the analytic law answered instead. A circuit
    /// where this keeps rising is being played beyond what the network was
    /// trained on.
    pub fn micro_outside(&self) -> u64 {
        self.newton.micro_outside
    }

    /// Move the history of every stored charge one sample forward, from
    /// the port voltages just solved.
    fn store_charges(&mut self) {
        let factor = self.companion;
        for &(device, at) in &self.devices {
            if !device.stores_charge() {
                continue;
            }
            let d = device.ports();
            let (mut q, mut c) = ([0.0; 3], [0.0; 9]);
            device.charge(&self.v[at..at + d], &mut q[..d], &mut c);
            for r in 0..d {
                let history = &mut self.charge_history[at + r];
                *history = match self.integration {
                    // The current the charge carried this sample is
                    // `factor q - history`.
                    Integration::Trapezoidal => 2.0 * factor * q[r] - *history,
                    Integration::Bdf2 => {
                        let previous = std::mem::replace(&mut self.charge_previous[at + r], q[r]);
                        factor * (4.0 * q[r] - previous) / 3.0
                    }
                };
            }
        }
    }

    /// Process a block. Any length; the result does not depend on how the
    /// stream is cut into blocks.
    ///
    /// # Panics
    /// If the slices differ in length.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (o, &i) in output.iter_mut().zip(input) {
            *o = self.process_sample(i);
        }
    }

    /// Process a block in place.
    pub fn process_in_place(&mut self, buffer: &mut [f32]) {
        for sample in buffer {
            *sample = self.process_sample(*sample);
        }
    }

    /// How the nonlinear solver has behaved so far.
    pub fn solver_stats(&self) -> SolverStats {
        SolverStats {
            iterations: self.newton.iterations,
            failures: self.failures,
        }
    }
}

/// The reduced linear system of a [`Processor`]; see
/// [`Processor::linear_system`]. Experimental.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct LinearSystem {
    pub ports: usize,
    pub states: usize,
    /// Width of the drive `z`.
    pub drive: usize,
    /// `ports + states + 1` rows of `drive + ports` values.
    pub matrix: Vec<f64>,
    pub gain: Vec<f64>,
    /// The drive at rest.
    pub rest: Vec<f64>,
    pub rest_currents: Vec<f64>,
}

/// The control an element gives the circuit, if any: every potentiometer,
/// and every delay line or periodic source with a range.
pub(crate) fn control_of(e: &Element) -> Option<Control> {
    let (value, kind) = match e.kind {
        Kind::Pot { r, taper, pos } => (
            pos,
            ControlKind::Potentiometer {
                resistance: r,
                taper,
            },
        ),
        Kind::Delay {
            range: Some((min_seconds, max_seconds)),
            pos,
            ..
        } => (
            pos,
            ControlKind::DelayTime {
                min_seconds,
                max_seconds,
            },
        ),
        Kind::VSource {
            wave: Some(wave), ..
        }
        | Kind::ISource {
            wave: Some(wave), ..
        } => {
            let (min_hertz, max_hertz) = wave.range?;
            (
                wave.pos,
                ControlKind::Rate {
                    min_hertz,
                    max_hertz,
                },
            )
        }
        _ => return None,
    };
    let name = match (&e.gang, e.name.chars().next()) {
        (Some(gang), _) => gang.clone(),
        (None, Some(c)) if e.name.len() > 1 => e.name[c.len_utf8()..].to_string(),
        _ => e.name.clone(),
    };
    Some(Control { name, value, kind })
}

/// The circuit's controls in netlist order, each with the elements it
/// moves: one, or the members of a gang. A gang takes the position and the
/// description of its first member.
pub(crate) fn controls_of(net: &Netlist) -> Vec<(Control, Vec<usize>)> {
    let mut controls: Vec<(Control, Vec<usize>)> = Vec::new();
    for (ei, e) in net.elements.iter().enumerate() {
        let Some(control) = control_of(e) else {
            continue;
        };
        let gang = e.gang.as_ref().and_then(|_| {
            controls
                .iter_mut()
                .find(|c| c.0.name.eq_ignore_ascii_case(&control.name))
        });
        match gang {
            Some(existing) => existing.1.push(ei),
            None => controls.push((control, vec![ei])),
        }
    }
    controls
}

#[cfg(test)]
mod tests {
    use crate::fused::Fused;
    use crate::Circuit;

    fn ac30() -> super::Processor {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../circuits/vox-ac30-top-boost.cir"
        );
        Circuit::read(path).unwrap().build(48_000.0).unwrap()
    }

    /// A plucked A, 0.3 V at its peak, and silence after it.
    fn pluck(samples: usize) -> impl Iterator<Item = f32> {
        (0..samples).map(|i| {
            let t = i as f64 / 48_000.0;
            let tone: f64 = (1..8)
                .map(|h| (std::f64::consts::TAU * 110.0 * h as f64 * t).sin() / h as f64)
                .sum();
            let decay = if t < 0.15 { (-t * 6.0).exp() } else { 0.0 };
            (0.3 * decay * tone) as f32
        })
    }

    /// The largest difference between the port voltages of two copies of
    /// the AC30 played the same pluck, `alter` changing the second one
    /// before each sample.
    fn apart(
        input: impl Iterator<Item = f32>,
        alter: impl Fn(&mut super::Processor),
    ) -> (f64, super::Processor, super::Processor) {
        let mut plain = ac30();
        let mut altered = plain.clone();
        let mut worst = 0.0f64;
        for input in input {
            alter(&mut altered);
            altered.process_sample(input);
            plain.process_sample(input);
            let apart = plain.v.iter().zip(&altered.v);
            worst = apart.fold(worst, |w, (a, b)| w.max((a - b).abs()));
        }
        (worst, plain, altered)
    }

    #[test]
    fn a_step_taken_with_the_factors_in_hand_lands_where_newton_does() {
        // One copy made to factor its Jacobian at every step, as Newton
        // does; the other takes the first step of most samples with the
        // factors of the sample before, and must arrive at the same port
        // voltages, to a thousandth of the tolerance (what is left is
        // rounding, gathered by the slow cathode and transformer states:
        // 4e-10 V on a plate at 330 V).
        let (worst, reusing, fresh) = apart(pluck(9_600), |p| p.newton.factored = false);
        assert!(
            worst < 1e-3 * super::TOLERANCE,
            "the port voltages are {worst:.2e} V apart"
        );
        // At least two samples in three spare a factorisation.
        let (used, made) = (reusing.newton.factorizations, fresh.newton.factorizations);
        assert!(
            used + 9_600 * 2 / 3 <= made,
            "{used} factorisations against {made}"
        );
    }

    #[test]
    fn starting_from_the_guess_lands_where_starting_from_the_last_solution_does() {
        // One copy made to start every sample from the previous solution;
        // the other starts from that solution carried on along the line
        // through the one before, and must arrive at the same port
        // voltages, to a thousandth of the tolerance, in fewer steps.
        let (worst, guessing, plain) = apart(pluck(9_600), |p| p.guessing = false);
        assert!(
            worst < 1e-3 * super::TOLERANCE,
            "the port voltages are {worst:.2e} V apart"
        );
        let (fewer, more) = (guessing.newton.iterations, plain.newton.iterations);
        assert!(fewer * 100 <= more * 96, "{fewer} steps against {more}");
        // A slow and loud swing, where the guess is nearly exact but the
        // input grid moves well past the tolerance between two samples:
        // the factors made a sample before only bring the ports nearer,
        // the last step is Newton's (taken as the last, the step of those
        // factors leaves 3e-9 V).
        let slow = (0..9_600).map(|i| {
            let t = i as f64 / 48_000.0;
            (2.0 * (std::f64::consts::TAU * 0.5 * t).sin()) as f32
        });
        let (worst, _, _) = apart(slow, |p| p.guessing = false);
        assert!(
            worst < 1e-3 * super::TOLERANCE,
            "on a slow swing the port voltages are {worst:.2e} V apart"
        );
    }

    #[test]
    fn a_bright_note_clipped_hard_starts_where_the_line_does_not_overshoot() {
        // A loud 3 kHz tone turns the ports sharply between two samples:
        // carried on along the line, the start would overshoot and cost a
        // quarter more steps; started from the last solution when the line
        // was the further, it costs no more than starting there always.
        let bright = (0..4_800).map(|i| {
            let t = i as f64 / 48_000.0;
            (std::f64::consts::TAU * 3_000.0 * t).sin() as f32
        });
        let (worst, guessing, plain) = apart(bright, |p| p.guessing = false);
        assert!(
            worst < 1e-3 * super::TOLERANCE,
            "the port voltages are {worst:.2e} V apart"
        );
        let (taken, held) = (guessing.newton.iterations, plain.newton.iterations);
        assert!(taken * 100 <= held * 106, "{taken} steps against {held}");
    }

    #[test]
    fn moving_a_control_or_solving_at_rest_lets_the_factors_go() {
        // The factors belong to the transient system at its control
        // positions: moving a control changes the system, and the
        // operating point is solved with the DC one.
        let mut p = ac30();
        for input in pluck(480) {
            p.process_sample(input);
        }
        assert!(p.newton.factored);
        let volume = p.control_index("Volume").unwrap();
        p.set_control(volume, 0.8);
        assert!(!p.newton.factored, "kept across a control move");
        let made = p.newton.factorizations;
        p.process_sample(0.0);
        assert!(p.newton.factorizations > made);
        p.reset();
        assert!(!p.newton.factored, "kept across the operating point");
    }

    #[test]
    fn rows_taken_eight_at_a_time_sum_bit_for_bit_as_one_at_a_time() {
        // The AC30's reduced system, every count of rows from one to
        // nineteen from several first rows (whole groups of eight, four,
        // two and the last one alone), against each row summed by itself:
        // a fused multiply-add per column, in their order, from what the
        // row held. Added for the readouts, taken away for the residual.
        let p = ac30();
        let sys = &p.transient;
        let x: Vec<f64> = (0..sys.nc).map(|c| (c as f64 * 0.37).sin() * 3.0).collect();
        let start = |r: usize| (r as f64 * 0.11).cos();
        for (first, columns) in [
            (0, 0..sys.zc),
            (0, sys.zc..sys.nc),
            (sys.m, 0..sys.nc),
            (7, 3..29),
        ] {
            for rows in 1..20.min(sys.nr - first) {
                let rows = first..first + rows;
                let x = &x[columns.start..columns.end];
                for minus in [false, true] {
                    let mut got: Vec<f64> = rows.clone().map(start).collect();
                    if minus {
                        sys.accumulate::<true>(rows.clone(), columns.clone(), x, &mut got);
                    } else {
                        sys.accumulate::<false>(rows.clone(), columns.clone(), x, &mut got);
                    }
                    for (r, got) in rows.clone().zip(&got) {
                        let mut want = start(r);
                        for (c, &x) in columns.clone().zip(x) {
                            let f = sys.ft[c * sys.nr + r];
                            want = if minus { -f } else { f }.fused(x, want);
                        }
                        assert_eq!(got.to_bits(), want.to_bits(), "row {r} of {rows:?}");
                    }
                }
            }
        }
    }

    /// `cargo test --release where_the_ac30_s_time_goes -- --ignored --nocapture`
    /// with `RUSTFLAGS="-C target-cpu=x86-64-v3"`: where a sample's budget
    /// goes (device evaluations, Jacobian and its factors, triangular
    /// solves), per regime, and what the same work costs at 10 ports - the
    /// ceiling of a hybrid that keeps only the collapsing stages exact.
    #[test]
    #[ignore = "profiled in a release build"]
    fn where_the_ac30_s_time_goes() {
        use crate::linalg::{factor_columns, solve_factored};
        use std::time::Instant;
        let sine = |hz: f64, volts: f64| -> Vec<f32> {
            (0..96_000)
                .map(|i| (volts * (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin()) as f32)
                .collect()
        };
        // ---- unit costs, at a played operating point, least of five runs
        let mut p = ac30();
        let controls = p.controls().len();
        for c in 0..controls {
            p.set_control(c, 1.0);
        }
        p.reset();
        for x in sine(3_000.0, 2.0) {
            p.process_sample(x);
        }
        let m = p.m;
        let mut cur = vec![0.0; m];
        let batch = 20_000;
        let mut eval = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                super::eval_devices(&p.devices, &p.v, &mut cur, &mut p.newton, None);
            }
            eval = eval.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        let mut jac = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                super::jacobian(&p.transient, &mut p.newton);
            }
            jac = jac.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        let mut factor = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                super::jacobian(&p.transient, &mut p.newton);
                assert!(factor_columns(&mut p.newton.jac, m, &mut p.newton.piv));
            }
            factor = factor.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64 - jac);
        }
        let mut solve = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                p.newton.delta.fill(1e-3);
                solve_factored(&p.newton.jac, m, &p.newton.piv, &mut p.newton.delta);
            }
            solve = solve.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        // The same factor and solve at 10 ports, on a well-posed matrix.
        let mut small = f64::MAX;
        let template: Vec<f64> = (0..100)
            .map(|k| f64::from(u8::from(k % 11 == 0)) + 0.03 * (k as f64).sin())
            .collect();
        let mut jac10 = vec![0.0; 100];
        let mut piv10 = vec![0usize; 10];
        let mut b10 = vec![1e-3f64; 10];
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                jac10.copy_from_slice(&template);
                assert!(factor_columns(&mut jac10, 10, &mut piv10));
                solve_factored(&jac10, 10, &piv10, &mut b10);
            }
            small = small.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        println!(
            "unit costs at {m} ports: eval {eval:.0} ns, jacobian {jac:.0} ns, factor {factor:.0} ns, solve {solve:.0} ns; factor+solve at 10 ports {small:.0} ns"
        );
        // ---- the sample's linear work outside Newton
        let (s_states, zc, nr) = (p.s, p.transient.zc, p.transient.nr);
        let mut product_p = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                p.transient.product(0..m, 0..zc, &p.z, &mut p.newton.p);
            }
            product_p = product_p.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        let mut readouts = f64::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            for _ in 0..batch {
                let nrm = nr - m;
                let (from_drive, from_ports) = p.readouts.split_at_mut(nrm);
                p.transient.product(m..nr, 0..zc, &p.z, from_drive);
                p.transient.product(m..nr, zc..zc + m, &p.cur, from_ports);
                for (a, b) in from_drive.iter_mut().zip(&*from_ports) {
                    *a += b;
                }
            }
            readouts = readouts.min(t.elapsed().as_secs_f64() * 1e9 / batch as f64);
        }
        println!(
            "linear work ({s_states} states, zc {zc}, nr {nr}): prediction p {product_p:.0} ns/sample, readout products {readouts:.0} ns/sample"
        );

        // ---- per regime: total, steps, factorisations, and the shares
        println!(
            "{:22} {:>9} {:>6} {:>8} | {:>6} {:>6} {:>6} {:>6}",
            "regime", "ns/sample", "steps", "factors", "eval%", "fact%", "solv%", "rest%"
        );
        for (name, hz, volts) in [
            ("soft 220 Hz 0.1 V", 220.0, 0.1),
            ("loud 220 Hz 2 V", 220.0, 2.0),
            ("bright 3 kHz 2 V", 3_000.0, 2.0),
            ("sag 82 Hz 2 V", 82.0, 2.0),
        ] {
            for (label, level) in [("default", 0.5), ("full", 1.0)] {
                let mut p = ac30();
                for c in 0..controls {
                    p.set_control(c, level);
                }
                p.reset();
                let input = sine(hz, volts);
                let (mut best, mut steps, mut factors) = (f64::MAX, 0.0, 0.0);
                for _ in 0..3 {
                    let mut q = p.clone();
                    let (i0, f0) = (q.newton.iterations, q.newton.factorizations);
                    let t = Instant::now();
                    for &x in &input {
                        q.process_sample(x);
                    }
                    best = best.min(t.elapsed().as_secs_f64() * 1e9 / input.len() as f64);
                    steps = (q.newton.iterations - i0) as f64 / input.len() as f64;
                    factors = (q.newton.factorizations - f0) as f64 / input.len() as f64;
                }
                let (e, f, so) = (steps * eval, factors * (jac + factor), steps * solve);
                let rest = (best - e - f - so).max(0.0);
                println!(
                    "{name:14} {label:7} {best:>9.0} {steps:>6.2} {factors:>8.2} | {:>5.0}% {:>5.0}% {:>5.0}% {:>5.0}%",
                    100.0 * e / best,
                    100.0 * f / best,
                    100.0 * so / best,
                    100.0 * rest / best,
                );
            }
        }
    }
}
