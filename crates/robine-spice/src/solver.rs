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
use crate::linalg::{lu_factor, lu_solve, solve_augmented};
use crate::netlist::{pot_halves, Element, Kind, Netlist, Taper};

/// Newton stops once a step moves no port voltage by more than this
/// (volts). That last step is still taken, and convergence is quadratic, so
/// the solution is far closer than this to the exact one.
const TOLERANCE: f64 = 1e-6;
/// Iteration cap per sample: bounds the worst case on the audio thread.
const MAX_ITERATIONS: usize = 50;
/// Iteration cap for the operating point, which runs off the hot path.
const MAX_DC_ITERATIONS: usize = 200;
/// Resistance given to an inductor when solving the operating point (ohms).
pub(crate) const DC_WINDING_RESISTANCE: f64 = 1e-6;
/// Source-stepping ramp used when the operating point does not converge
/// directly.
const DC_STEPS: usize = 50;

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

/// A potentiometer of the circuit, exposed as a control.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    /// Name of the potentiometer (the netlist name without its `P`).
    pub name: String,
    /// Wiper position, `0..=1`.
    pub value: f64,
    /// Total track resistance in ohms.
    pub resistance: f64,
    /// How the position maps to the resistance split.
    pub taper: Taper,
}

/// Counters describing how the nonlinear solver has behaved since the
/// processor was built.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SolverStats {
    /// Newton iterations performed on the audio path.
    pub iterations: u64,
    /// Samples for which Newton hit its iteration cap. The processor keeps
    /// running from its previous solution when that happens.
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

/// How the netlist maps onto unknowns, ports and states. Shared by the
/// transient and the DC system so that their rows line up.
struct Layout {
    /// Number of unknowns: node voltages then branch currents.
    n: usize,
    /// Branch-current unknown of each element that has one.
    branch: Vec<Option<usize>>,
    devices: Vec<(Device, usize)>,
    ports: Vec<Probe>,
    /// Element index and readout of each state (capacitor voltage or
    /// inductor current).
    states: Vec<(usize, Probe)>,
    /// Potentiometer track halves.
    sections: Vec<Probe>,
    /// For each control, its `(section, is the low half)` entries.
    control_sections: Vec<Vec<(usize, bool)>>,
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
            states: Vec::new(),
            sections: Vec::new(),
            control_sections: Vec::new(),
            output: Probe::between(net.output.0, net.output.1),
        };
        for (ei, e) in net.elements.iter().enumerate() {
            let nd = &e.nodes;
            match e.kind {
                Kind::VSource { .. } | Kind::Vcvs { .. } => {
                    l.branch[ei] = Some(n);
                    n += 1;
                }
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
                Kind::Diode { is, n: ideality } => {
                    // A diode back to back with an earlier one shares its
                    // port: one unknown for the pair instead of two.
                    let reversed = Probe::between(nd[1], nd[0]);
                    let mate = l.devices.iter_mut().find(|(device, at)| {
                        matches!(device, Device::Diode { .. }) && l.ports[*at] == reversed
                    });
                    match mate {
                        Some((device, _)) => *device = device.with_reverse_diode(is, ideality),
                        None => {
                            l.devices.push((Device::diode(is, ideality), l.ports.len()));
                            l.ports.push(Probe::between(nd[0], nd[1]));
                        }
                    }
                }
                Kind::Bjt { pnp, is, bf, br } => {
                    let (c, b, em) = (nd[0], nd[1], nd[2]);
                    l.devices.push((Device::bjt(is, bf, br), l.ports.len()));
                    if pnp {
                        l.ports.push(Probe::between(em, b));
                        l.ports.push(Probe::between(c, b));
                    } else {
                        l.ports.push(Probe::between(b, em));
                        l.ports.push(Probe::between(b, c));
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
                    l.control_sections.push(mine);
                }
                Kind::Resistor { .. }
                | Kind::ISource { .. }
                | Kind::Vccs { .. }
                | Kind::Cccs { .. } => {}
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
    /// Width of the linear drive `z`: states (transient only), input, 1.
    zc: usize,
    /// Kept rows: ports, state readouts, output.
    nr: usize,
    /// Kept columns: `zc` then the port currents.
    nc: usize,
    /// Potentiometer sections.
    p: usize,
    /// `(nr + p) x (nc + p)` at the nominal potentiometer conductances.
    base: Vec<f64>,
    /// `nr x nc` at the current potentiometer positions.
    f: Vec<f64>,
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
        let zc = state_cols + 2;
        let (input_col, one_col) = (state_cols, state_cols + 1);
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
                    Kind::VSource { dc } => {
                        let k = l.branch[ei].unwrap();
                        a.branch(node(0), node(1), k);
                        rhs.add(Some(k), one_col, dc);
                        if ei == net.input {
                            rhs.add(Some(k), input_col, 1.0);
                        }
                    }
                    Kind::ISource { dc } => {
                        rhs.add(node(0), one_col, -dc);
                        rhs.add(node(1), one_col, dc);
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
                    Kind::Diode { .. } => a.conductance(node(0), node(1), GMIN),
                    Kind::Bjt { .. } => {
                        a.conductance(node(1), node(2), GMIN);
                        a.conductance(node(1), node(0), GMIN);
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

        let nr = m + l.states.len() + 1;
        let probes: Vec<Probe> = l
            .ports
            .iter()
            .copied()
            .chain(l.states.iter().map(|s| s.1))
            .chain([l.output])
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
        true
    }

    #[inline]
    fn row(&self, r: usize) -> &[f64] {
        &self.f[r * self.nc..(r + 1) * self.nc]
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
    /// Augmented system `[J | -g]`, `m x (m + 1)`.
    jac: Vec<f64>,
    delta: Vec<f64>,
    /// `d i[c] / d v[c]` of each port.
    own: Vec<f64>,
    /// `d i[partner[c][k]] / d v[c]`: what a port's voltage does to the
    /// other ports of its device. Zero in unused slots.
    cross: Vec<[f64; 2]>,
    /// The other ports of the port's device; unused slots hold the port
    /// itself.
    partner: Vec<[usize; 2]>,
    previous: Vec<f64>,
    iterations: u64,
}

impl Newton {
    fn new(m: usize, devices: &[(Device, usize)]) -> Newton {
        let mut partner: Vec<[usize; 2]> = (0..m).map(|c| [c, c]).collect();
        for &(device, at) in devices {
            let d = device.ports();
            for c in 0..d {
                let others = (0..d).filter(|&r| r != c);
                for (slot, r) in others.enumerate() {
                    partner[at + c][slot] = at + r;
                }
            }
        }
        Newton {
            p: vec![0.0; m],
            jac: vec![0.0; m * (m + 1)],
            delta: vec![0.0; m],
            own: vec![0.0; m],
            cross: vec![[0.0; 2]; m],
            partner,
            previous: vec![0.0; m],
            iterations: 0,
        }
    }
}

/// Evaluate every device at port voltages `v`: port currents into `cur`,
/// each port's own conductance into `w.own` and the conductances it induces
/// in the other ports of its device into `w.cross`.
fn eval_devices(devices: &[(Device, usize)], v: &[f64], cur: &mut [f64], w: &mut Newton) {
    let mut j = [0.0; 9];
    for &(device, at) in devices {
        let d = device.ports();
        device.eval(&v[at..at + d], &mut cur[at..at + d], &mut j);
        for c in 0..d {
            w.own[at + c] = j[3 * c + c];
            let others = (0..d).filter(|&r| r != c);
            for (slot, r) in others.enumerate() {
                w.cross[at + c][slot] = j[3 * r + c];
            }
        }
    }
}

/// Solve `v = p + K i(v)` for the port voltages, starting from the `v`
/// passed in. On success `cur` holds the port currents at the solution. On
/// failure `v` and `cur` are restored to the starting point.
fn newton(
    sys: &Reduced,
    z: &[f64],
    devices: &[(Device, usize)],
    v: &mut [f64],
    cur: &mut [f64],
    w: &mut Newton,
    max_iterations: usize,
) -> bool {
    let (m, zc) = (sys.m, sys.zc);
    if m == 0 {
        return true;
    }
    for r in 0..m {
        w.p[r] = dot(&sys.row(r)[..zc], z);
    }
    w.previous.copy_from_slice(v);
    for _ in 0..max_iterations {
        w.iterations += 1;
        eval_devices(devices, v, cur, w);
        // Residual g = v - p - K i and Jacobian J = I - K di/dv, one row of
        // the augmented system [J | -g] at a time. A port's current depends
        // on its own voltage and on those of the other ports of its device.
        for (r, row) in w.jac.chunks_exact_mut(m + 1).enumerate() {
            let k = &sys.row(r)[zc..];
            let mut g = v[r] - w.p[r];
            let columns = row.iter_mut().zip(k).zip(cur.iter());
            let partials = w.own.iter().zip(&w.cross).zip(&w.partner);
            for (((j, &k_own), &i), ((&own, cross), partner)) in columns.zip(partials) {
                g -= k_own * i;
                *j = -(k_own * own + k[partner[0]] * cross[0] + k[partner[1]] * cross[1]);
            }
            row[r] += 1.0;
            row[m] = -g;
        }
        if !solve_augmented(&mut w.jac, m, &mut w.delta) {
            break;
        }
        let step = w.delta.iter().fold(0.0f64, |a, d| a.max(d.abs()));
        if !step.is_finite() {
            break;
        }
        if step < TOLERANCE {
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
            return true;
        }
        for &(device, at) in devices {
            for r in at..at + device.ports() {
                v[r] = device.limit(r - at, v[r] + w.delta[r], v[r]);
            }
        }
    }
    v.copy_from_slice(&w.previous);
    eval_devices(devices, v, cur, w);
    false
}

#[derive(Debug, Clone)]
struct ControlState {
    public: Control,
    /// `(section index, is the low half)`.
    sections: Vec<(usize, bool)>,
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
    /// Linear drive: the states, the input sample, 1.
    z: Vec<f64>,
    next: Vec<f64>,
    integration: Integration,
    /// Companion conductance of each capacitor, resistance of each inductor.
    gain: Vec<f64>,
    /// Previous readout of each state (BDF2 needs two steps of history).
    aux: Vec<f64>,
    v: Vec<f64>,
    cur: Vec<f64>,
    newton: Newton,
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
        let pots = net.elements.iter().filter_map(pot_of);
        for ((name, r, taper, pos), sections) in pots.zip(&l.control_sections) {
            let (low, high) = pot_halves(r, taper, pos);
            for &(section, is_low) in sections {
                nominal[section] = 1.0 / if is_low { low } else { high };
            }
            controls.push(ControlState {
                public: Control {
                    name,
                    value: pos,
                    resistance: r,
                    taper,
                },
                sections: sections.clone(),
            });
        }

        let transient = Reduced::assemble(net, &l, Some(companion), &nominal)?;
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
        let mut z = vec![0.0; s + 2];
        z[s + 1] = 1.0;
        let mut processor = Processor {
            sample_rate,
            m,
            s,
            newton: Newton::new(m, &l.devices),
            devices: l.devices,
            transient,
            dc,
            rest_z: z.clone(),
            z,
            next: vec![0.0; s],
            integration,
            gain,
            aux: vec![0.0; s],
            rest_aux: vec![0.0; s],
            v: vec![0.0; m],
            cur: vec![0.0; m],
            dg: vec![0.0; nominal.len()],
            nominal,
            controls,
            rest_valid: false,
            rest_v: vec![0.0; m],
            rest_cur: vec![0.0; m],
            failures: 0,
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
        let mut drive = [0.0, 1.0];
        self.rest_v.fill(0.0);
        let mut ok = newton(
            &self.dc,
            &drive,
            &self.devices,
            &mut self.rest_v,
            &mut self.rest_cur,
            &mut self.newton,
            MAX_DC_ITERATIONS,
        );
        if !ok {
            // Source stepping: bring the supplies up gradually, each step
            // starting from the previous solution.
            self.rest_v.fill(0.0);
            for k in 1..=DC_STEPS {
                drive[1] = k as f64 / DC_STEPS as f64;
                ok = newton(
                    &self.dc,
                    &drive,
                    &self.devices,
                    &mut self.rest_v,
                    &mut self.rest_cur,
                    &mut self.newton,
                    MAX_DC_ITERATIONS,
                );
                if !ok {
                    break;
                }
            }
        }
        self.newton.iterations = iterations;
        if !ok {
            return false;
        }
        // At rest a capacitor carries no current and an inductor no
        // voltage, which for both means: history = gain * readout.
        for k in 0..self.s {
            let row = self.dc.row(self.m + k);
            let readout = dot(&row[..2], &drive) + dot(&row[2..], &self.rest_cur);
            self.rest_z[k] = self.gain[k] * readout;
            self.rest_aux[k] = readout;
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

    /// Size of the nonlinear system solved for every sample: one per diode,
    /// two per transistor.
    pub fn nonlinear_port_count(&self) -> usize {
        self.m
    }

    /// The circuit's potentiometers and their current positions.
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

    /// Move a potentiometer. `value` is clamped to `0..=1`.
    ///
    /// Real-time safe and cheap (a solve the size of the number of
    /// potentiometer halves), but it is a step change: ramp the value
    /// yourself if the circuit passes DC through the control.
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
        Self::apply(control, &self.nominal, &mut self.dg);
        if !self.transient.update(&self.dg) {
            // Cannot happen for a circuit that was solvable when built, but
            // never leave the matrices and the reported value out of step.
            control.public.value = previous;
            Self::apply(control, &self.nominal, &mut self.dg);
            return;
        }
        self.rest_valid = false;
    }

    fn apply(control: &ControlState, nominal: &[f64], dg: &mut [f64]) {
        let c = &control.public;
        let (low, high) = pot_halves(c.resistance, c.taper, c.value);
        for &(section, is_low) in &control.sections {
            dg[section] = 1.0 / if is_low { low } else { high } - nominal[section];
        }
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
        self.aux.copy_from_slice(&self.rest_aux);
        self.v.copy_from_slice(&self.rest_v);
        self.cur.copy_from_slice(&self.rest_cur);
    }

    /// Process one sample. `1.0` at the input is 1 V across the input
    /// source, and the output is the output voltage in volts.
    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let (m, s) = (self.m, self.s);
        let zc = s + 2;
        self.z[s] = f64::from(input);
        if !newton(
            &self.transient,
            &self.z,
            &self.devices,
            &mut self.v,
            &mut self.cur,
            &mut self.newton,
            MAX_ITERATIONS,
        ) {
            self.failures += 1;
        }
        for k in 0..s {
            let row = self.transient.row(m + k);
            let readout = dot(&row[..zc], &self.z) + dot(&row[zc..], &self.cur);
            self.next[k] = match self.integration {
                Integration::Trapezoidal => 2.0 * self.gain[k] * readout - self.z[k],
                Integration::Bdf2 => {
                    let previous = std::mem::replace(&mut self.aux[k], readout);
                    self.gain[k] * (4.0 * readout - previous) / 3.0
                }
            };
        }
        let row = self.transient.row(m + s);
        let output = dot(&row[..zc], &self.z) + dot(&row[zc..], &self.cur);
        self.z[..s].copy_from_slice(&self.next);
        output as f32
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

/// `(control name, resistance, taper, position)` of a potentiometer.
pub(crate) fn pot_of(e: &Element) -> Option<(String, f64, Taper, f64)> {
    match e.kind {
        Kind::Pot { r, taper, pos } => {
            let name = match e.name.chars().next() {
                Some(c) if e.name.len() > 1 => e.name[c.len_utf8()..].to_string(),
                _ => e.name.clone(),
            };
            Some((name, r, taper, pos))
        }
        _ => None,
    }
}
