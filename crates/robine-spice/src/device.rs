//! Nonlinear devices, written the way SPICE writes them so that ngspice can
//! serve as the reference: same junction law, same temperature, same `GMIN`.
//!
//! A device is a set of two-terminal ports. Given its port voltages it
//! returns the current through each port and the Jacobian between them.

use crate::math;

/// Thermal voltage `kT/q` at SPICE's nominal 27 °C.
pub(crate) const VT: f64 = 1.380649e-23 * 300.15 / 1.602176634e-19;

/// Conductance SPICE places across every junction. It is linear, so it is
/// stamped into the circuit matrix rather than evaluated here.
pub(crate) const GMIN: f64 = 1e-12;

/// How far past the corner of its plate curve a pentode is allowed to land
/// when a Newton step crosses it (volts).
const PLATE_CORNER: f64 = 1e-7;

/// Above this exponent the junction law continues as its tangent. No
/// converged solution gets near it; it only keeps wild Newton iterates
/// finite.
const EXP_KNEE: f64 = 80.0;

/// Current and conductance of a SPICE junction: Shockley's law in forward
/// and moderate reverse bias, SPICE's cubic tail below `-3 n Vt`.
#[inline]
fn junction(v: f64, is: f64, nvt: f64) -> (f64, f64) {
    if v >= -3.0 * nvt {
        let x = v / nvt;
        let (e, de) = if x > EXP_KNEE {
            let knee = math::exp(EXP_KNEE);
            (knee * (1.0 + x - EXP_KNEE), knee)
        } else {
            let e = math::exp(x);
            (e, e)
        };
        (is * (e - 1.0), is * de / nvt)
    } else {
        let arg = 3.0 * nvt / (v * std::f64::consts::E);
        let arg = arg * arg * arg;
        (-is * (1.0 + arg), is * 3.0 * arg / v)
    }
}

/// Keep a tube port's Newton step within [`TUBE_STEP`] volts. The tube
/// laws are smooth, but a step computed far from the solution can fly
/// hundreds of volts past every working point into cut-off, where the
/// slopes vanish and the step computed there is as wild: the AC30's output
/// stage at full drive bounced so between ±600 V for 40 of its 50
/// iterations and blew the audio thread's budget (tests/worst_case.rs).
/// No port moves [`TUBE_STEP`] volts between two samples' solutions, so
/// the bound only shortens the flights, Newton's direction and the
/// solution converged to stay what they were, and the last step, below
/// the bound by far, is still taken whole.
#[inline]
fn limit_tube(new: f64, old: f64) -> f64 {
    new.clamp(old - TUBE_STEP, old + TUBE_STEP)
}

/// How far a tube port may move in one Newton step (volts): past any move
/// a sample asks for, within what a flight into cut-off asks for.
const TUBE_STEP: f64 = 200.0;

/// SPICE's `pnjlim`: keep a junction voltage from running up the
/// exponential faster than the logarithm of the step it asked for.
#[inline]
fn limit_junction(new: f64, old: f64, nvt: f64, vcrit: f64) -> f64 {
    if new > vcrit && (new - old).abs() > 2.0 * nvt {
        if old > 0.0 {
            let arg = 1.0 + (new - old) / nvt;
            if arg > 0.0 {
                old + nvt * arg.ln()
            } else {
                vcrit
            }
        } else {
            nvt * (new / nvt).ln()
        }
    } else {
        new
    }
}

fn critical_voltage(is: f64, nvt: f64) -> f64 {
    nvt * (nvt / (std::f64::consts::SQRT_2 * is)).ln()
}

/// The capacitance of a junction's depletion layer, as SPICE writes it:
/// `cj0 / (1 - v / vj)^m` up to `fc vj`, and its tangent beyond, where the
/// formula would run to infinity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Depletion {
    pub cj0: f64,
    pub vj: f64,
    pub m: f64,
    pub fc: f64,
}

impl Depletion {
    #[cfg(test)]
    pub(crate) const NONE: Depletion = Depletion {
        cj0: 0.0,
        vj: 1.0,
        m: 0.5,
        fc: 0.5,
    };

    /// Charge held and capacitance at junction voltage `v`.
    #[inline]
    fn at(&self, v: f64) -> (f64, f64) {
        if self.cj0 == 0.0 {
            return (0.0, 0.0);
        }
        let knee = self.fc * self.vj;
        if v < knee {
            let arg = 1.0 - v / self.vj;
            let sarg = arg.powf(-self.m);
            (
                self.cj0 * self.vj * (1.0 - arg * sarg) / (1.0 - self.m),
                self.cj0 * sarg,
            )
        } else {
            let f1 = self.vj * (1.0 - (1.0 - self.fc).powf(1.0 - self.m)) / (1.0 - self.m);
            let f2 = (1.0 - self.fc).powf(1.0 + self.m);
            let f3 = 1.0 - self.fc * (1.0 + self.m);
            let past = f3 * (v - knee) + self.m / (2.0 * self.vj) * (v * v - knee * knee);
            (
                self.cj0 * (f1 + past / f2),
                self.cj0 * (f3 + self.m * v / self.vj) / f2,
            )
        }
    }
}

/// A diode: SPICE's static junction and its breakdown, plus the charge it
/// stores (`tt` times its current, and the depletion layer). Its series
/// resistance is a resistor of the circuit, before the junction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DiodeModel {
    pub is: f64,
    pub n: f64,
    pub tt: f64,
    pub depletion: Depletion,
    /// Reverse breakdown voltage, zero for none, and the current at it.
    pub bv: f64,
    pub ibv: f64,
    /// Series resistance.
    pub rs: f64,
}

/// One junction of a device.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Junction {
    is: f64,
    nvt: f64,
    vcrit: f64,
    tt: f64,
    depletion: Depletion,
    /// Where the breakdown starts, moved from `bv` so that the current at
    /// `bv` is `ibv` (SPICE's `tBrkdwnV`); infinite for none.
    breakdown: f64,
}

/// SPICE's breakdown knee: the voltage past which the reverse current runs
/// up an exponential, chosen so that `ibv` flows at `bv`. As in ngspice, the
/// exponential has the diode's emission coefficient and the slope of the
/// saturation current the bare thermal voltage.
fn breakdown_knee(is: f64, nvt: f64, bv: f64, ibv: f64) -> f64 {
    if bv <= 0.0 {
        return f64::INFINITY;
    }
    if ibv < is * bv / VT {
        return bv;
    }
    let tol = 1e-9 * ibv;
    let mut xbv = bv - nvt * (1.0 + ibv / is).ln();
    for _ in 0..25 {
        xbv = bv - nvt * (ibv / is + 1.0 - xbv / VT).ln();
        let xcbv = is * (((bv - xbv) / nvt).exp() - 1.0 + xbv / VT);
        if (xcbv - ibv).abs() <= tol {
            break;
        }
    }
    xbv
}

impl Junction {
    fn new(model: DiodeModel) -> Junction {
        let nvt = model.n * VT;
        Junction {
            is: model.is,
            nvt,
            vcrit: critical_voltage(model.is, nvt),
            tt: model.tt,
            depletion: model.depletion,
            breakdown: breakdown_knee(model.is, nvt, model.bv, model.ibv),
        }
    }

    /// Current and conductance at junction voltage `v`: the junction law,
    /// and past the breakdown knee an exponential the other way.
    #[inline]
    fn current(&self, v: f64) -> (f64, f64) {
        if v >= -self.breakdown {
            junction(v, self.is, self.nvt)
        } else {
            let e = math::exp((-(self.breakdown + v) / self.nvt).min(EXP_KNEE));
            (-self.is * e, self.is * e / self.nvt)
        }
    }

    /// SPICE's limiting, on whichever side of the junction the step goes.
    #[inline]
    fn limit(&self, new: f64, old: f64) -> f64 {
        if new < -self.breakdown {
            let (n, o) = (-(new + self.breakdown), -(old + self.breakdown));
            -(limit_junction(n, o, self.nvt, self.vcrit) + self.breakdown)
        } else {
            limit_junction(new, old, self.nvt, self.vcrit)
        }
    }

    fn stores_charge(&self) -> bool {
        self.tt > 0.0 || self.depletion.cj0 > 0.0
    }

    /// Charge stored and capacitance at junction voltage `v`.
    #[inline]
    fn charge(&self, v: f64) -> (f64, f64) {
        let (q, c) = self.depletion.at(v);
        if self.tt > 0.0 {
            let (i, g) = self.current(v);
            (q + self.tt * i, c + self.tt * g)
        } else {
            (q, c)
        }
    }
}

/// Current of a field-effect channel in normal mode (`vds >= 0`), with its
/// derivatives with respect to `vgs` and `vds`: Shichman and Hodges' square
/// law, `beta (vgs - vto)^2 (1 + lambda vds)` once saturated.
#[inline]
fn channel(vto: f64, beta: f64, lambda: f64, vgs: f64, vds: f64) -> (f64, f64, f64) {
    let over = vgs - vto;
    if over <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let slope = beta * (1.0 + lambda * vds);
    if over >= vds {
        // Linear region.
        let shape = vds * (2.0 * over - vds);
        (
            slope * shape,
            slope * 2.0 * vds,
            beta * lambda * shape + slope * 2.0 * (over - vds),
        )
    } else {
        // Saturation.
        let shape = over * over;
        (slope * shape, slope * 2.0 * over, beta * lambda * shape)
    }
}

/// A channel that conducts both ways: with the drain below the source the
/// two ends trade places. Returns the current from drain to source and its
/// derivatives with respect to `vgs` and `vds`.
#[inline]
fn symmetric_channel(vto: f64, beta: f64, lambda: f64, vgs: f64, vds: f64) -> (f64, f64, f64) {
    if vds >= 0.0 {
        channel(vto, beta, lambda, vgs, vds)
    } else {
        let (id, gm, gds) = channel(vto, beta, lambda, vgs - vds, -vds);
        (-id, -gm, gm + gds)
    }
}

/// `ln(1 + e^x)` and its derivative, the logistic function, without
/// overflow.
#[inline]
fn softplus(x: f64) -> (f64, f64) {
    if x > 40.0 {
        (x, 1.0)
    } else {
        let e = math::exp(x);
        (math::ln_1p(e), e / (1.0 + e))
    }
}

/// `x^p` and its derivative for `x >= 0`, both zero at zero.
#[inline]
fn power(x: f64, p: f64) -> (f64, f64) {
    if x > 0.0 {
        let y = math::pow(x, p);
        (y, p * y / x)
    } else {
        (0.0, 0.0)
    }
}

/// Junction field-effect transistor, SPICE level 1 (Shichman-Hodges).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct JfetModel {
    pub p_channel: bool,
    pub vto: f64,
    pub beta: f64,
    pub lambda: f64,
    pub is: f64,
    /// Depletion layers of the gate-source and gate-drain junctions.
    pub gs: Depletion,
    pub gd: Depletion,
}

/// Bipolar transistor: SPICE's Gummel-Poon model. The transport current is
/// divided by the base charge, which the Early effect and high injection
/// raise; the base current adds the recombination of each junction to the
/// diffusion; the forward transit time grows with the current and the
/// collector voltage. The emitter and collector resistances are resistors
/// of the circuit; the base resistance is one too when it is constant, and
/// a third port of the device when it falls with the base current.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BjtModel {
    pub pnp: bool,
    pub is: f64,
    pub bf: f64,
    pub br: f64,
    /// Emission coefficients of the transport current, forward and reverse.
    pub nf: f64,
    pub nr: f64,
    /// Recombination of the base-emitter and base-collector junctions:
    /// saturation currents (zero for none) and emission coefficients.
    pub ise: f64,
    pub ne: f64,
    pub isc: f64,
    pub nc: f64,
    /// Inverses of the forward and reverse Early voltages; zero for none.
    pub inv_vaf: f64,
    pub inv_var: f64,
    /// Inverses of the forward and reverse knee currents of high
    /// injection; zero for none.
    pub inv_ikf: f64,
    pub inv_ikr: f64,
    /// Forward and reverse transit times.
    pub tf: f64,
    pub tr: f64,
    /// How the forward transit time grows: by up to `xtf` times, with the
    /// current around `itf`, and with the base-collector voltage over
    /// `1.44 vtf` (`inv_vtf` is `1 / (1.44 vtf)`, zero for none).
    pub xtf: f64,
    pub inv_vtf: f64,
    pub itf: f64,
    /// Depletion layers of the base-emitter and base-collector junctions.
    pub be: Depletion,
    pub bc: Depletion,
    /// Base resistance at low current, its least value at high current,
    /// and the current where it is half way (zero: it follows the base
    /// charge instead).
    pub rb: f64,
    pub rbm: f64,
    pub irb: f64,
    /// Emitter and collector resistances.
    pub re: f64,
    pub rc: f64,
}

impl BjtModel {
    /// Whether the base resistance depends on the operating point, so that
    /// it has to be a port of the device.
    pub(crate) fn varying_base(&self) -> bool {
        self.rb > 0.0 && self.rbm != self.rb
    }
}

/// The static part of a Gummel-Poon transistor at one operating point.
struct Gummel {
    /// Forward diffusion current and its slope.
    cbe: f64,
    gbe: f64,
    /// Base charge and its derivatives with respect to `vbe` and `vbc`.
    qb: f64,
    dqb_be: f64,
    dqb_bc: f64,
    /// Port currents and Jacobian, base-emitter then base-collector.
    i: [f64; 2],
    j: [f64; 4],
    /// Base current and its derivatives.
    ib: f64,
    dib_be: f64,
    dib_bc: f64,
}

/// SPICE's `bjtload`, the static currents.
#[inline]
fn gummel_poon(m: &BjtModel, inv_bf: f64, inv_br: f64, vbe: f64, vbc: f64) -> Gummel {
    let (cbe, gbe) = junction(vbe, m.is, m.nf * VT);
    let (cbc, gbc) = junction(vbc, m.is, m.nr * VT);
    let (cben, gben) = if m.ise > 0.0 {
        junction(vbe, m.ise, m.ne * VT)
    } else {
        (0.0, 0.0)
    };
    let (cbcn, gbcn) = if m.isc > 0.0 {
        junction(vbc, m.isc, m.nc * VT)
    } else {
        (0.0, 0.0)
    };
    let q1 = 1.0 / (1.0 - vbc * m.inv_vaf - vbe * m.inv_var);
    let q2 = m.inv_ikf * cbe + m.inv_ikr * cbc;
    // Without high injection `q2` is zero and the base charge is `q1`.
    let arg = (1.0 + 4.0 * q2).max(0.0);
    let sq = if arg > 0.0 { arg.sqrt() } else { 1.0 };
    let qb = q1 * (1.0 + sq) / 2.0;
    let dqb_be = q1 * (qb * m.inv_var + m.inv_ikf * gbe / sq);
    let dqb_bc = q1 * (qb * m.inv_vaf + m.inv_ikr * gbc / sq);
    // Transport current: collector to emitter, which is into the
    // base-emitter port and out of the base-collector one.
    let it = (cbe - cbc) / qb;
    let dit_be = (gbe - it * dqb_be) / qb;
    let dit_bc = (-gbc - it * dqb_bc) / qb;
    let (ibe, gibe) = (cbe * inv_bf + cben, gbe * inv_bf + gben);
    let (ibc, gibc) = (cbc * inv_br + cbcn, gbc * inv_br + gbcn);
    Gummel {
        cbe,
        gbe,
        qb,
        dqb_be,
        dqb_bc,
        i: [ibe + it, ibc - it],
        j: [gibe + dit_be, dit_bc, -dit_be, gibc - dit_bc],
        ib: ibe + ibc,
        dib_be: gibe,
        dib_bc: gibc,
    }
}

/// SPICE's base resistance at base current `ib` and base charge `qb`, with
/// its derivatives with respect to them.
#[inline]
fn base_resistance(m: &BjtModel, ib: f64, qb: f64) -> (f64, f64, f64) {
    let spread = m.rb - m.rbm;
    if m.irb > 0.0 {
        // Hauser's crowding of the base current to the edge of the
        // emitter: `rbm + 3 (rb - rbm) (tan z - z) / (z tan^2 z)`.
        let ratio = ib / m.irb;
        let (x, dx) = if ratio > 1e-9 {
            (ratio, 1.0 / m.irb)
        } else {
            (1e-9, 0.0)
        };
        let (rx, s) = (x.sqrt(), (1.0 + 14.59025 * x).sqrt());
        let z = (s - 1.0) / (2.4317 * rx);
        let dz = (14.59025 / (2.0 * s) * rx - (s - 1.0) / (2.0 * rx)) / (2.4317 * x);
        let t = z.tan();
        let (num, den) = (t - z, z * t * t);
        let d_num = t * t;
        let d_den = t * t + 2.0 * z * t * (1.0 + t * t);
        let f = num / den;
        let df = (d_num * den - num * d_den) / (den * den);
        (m.rbm + 3.0 * spread * f, 3.0 * spread * df * dz * dx, 0.0)
    } else {
        (m.rbm + spread / qb, 0.0, -spread / (qb * qb))
    }
}

/// MOSFET, SPICE level 1 (Shichman-Hodges) without body effect: the square
/// law of the channel and the two junctions of the bulk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MosfetModel {
    pub p_channel: bool,
    /// Threshold as SPICE has it: negative for an enhancement P channel.
    pub vto: f64,
    /// `KP W / (2 L)`.
    pub beta: f64,
    pub lambda: f64,
    pub is: f64,
}

/// How a triode's currents follow its voltages.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TriodeModel {
    /// Dempwolf and Zölzer, "A physically-motivated triode model for
    /// circuit simulations" (DAFx-11): cathode and grid currents are
    /// smoothed power laws.
    DempwolfZolzer {
        g: f64,
        mu: f64,
        gamma: f64,
        c: f64,
        gg: f64,
        xi: f64,
        cg: f64,
        ig0: f64,
    },
    /// Child-Langmuir three-halves law, no grid current.
    ChildLangmuir { mu: f64, k: f64 },
}

/// Koren's pentode, with a grid that starts conducting around `vg` over a
/// knee `kn` volts wide and then behaves as the resistance `rgk`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PentodeModel {
    pub mu: f64,
    pub ex: f64,
    pub kg1: f64,
    pub kg2: f64,
    pub kp: f64,
    pub kvb: f64,
    pub rgk: f64,
    pub vg: f64,
    pub kn: f64,
}

impl PentodeModel {
    /// Coefficients of the parabola joining "no grid current" to the
    /// resistive branch: `a v^2 + b v + c` between `vg - kn` and `vg + kn`.
    pub(crate) fn knee(&self) -> (f64, f64, f64) {
        let a = 1.0 / (4.0 * self.kn * self.rgk);
        let b = (self.kn - self.vg) / (2.0 * self.kn * self.rgk);
        let d = self.vg - self.kn;
        (a, b, -a * d * d - b * d)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Device {
    /// One port, anode to cathode.
    Diode(Junction),
    /// One port carrying two diodes back to back: `forward` conducts for a
    /// positive port voltage, `reverse` for a negative one.
    DiodePair {
        forward: Junction,
        reverse: Junction,
        /// The reverse diode sees `-v - offset`: zero for two diodes across
        /// the same two nodes, the voltage between the two fixed nodes for
        /// a clamp's two diodes from one node to two rails (see
        /// [`Device::with_clamp_diode`]).
        offset: f64,
    },
    /// Two ports: base-emitter then base-collector (reversed for a PNP, so
    /// the same equations serve both polarities), and, when the base
    /// resistance varies, what it conducts beyond `rb`, external to
    /// internal base.
    Bjt {
        model: BjtModel,
        inv_bf: f64,
        inv_br: f64,
        vcrit: f64,
    },
    /// Two ports: gate-source then gate-drain (reversed for a P channel).
    Jfet { model: JfetModel, vcrit: f64 },
    /// Gate-source then drain-source, and bulk-source when the bulk is not
    /// tied to the source (all reversed for a P channel). The first port
    /// only reads a voltage: a gate draws no current.
    Mosfet {
        model: MosfetModel,
        vcrit: f64,
        bulk: bool,
    },
    /// Two ports: grid-cathode then plate-cathode.
    Triode(TriodeModel),
    /// Three ports: grid-cathode, screen-cathode, plate-cathode.
    Pentode(PentodeModel),
}

impl Device {
    /// What this device is, as a learned law's signature begins.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Device::Diode(_) => "diode",
            Device::DiodePair { .. } => "diode-pair",
            Device::Bjt { .. } => "bjt",
            Device::Jfet { .. } => "jfet",
            Device::Mosfet { .. } => "mosfet",
            Device::Triode(_) => "triode",
            Device::Pentode(_) => "pentode",
        }
    }

    pub(crate) fn diode(model: DiodeModel) -> Device {
        Device::Diode(Junction::new(model))
    }

    /// This diode with another one connected across it the other way
    /// round.
    pub(crate) fn with_reverse_diode(self, model: DiodeModel) -> Device {
        let Device::Diode(forward) = self else {
            unreachable!("only single diodes are paired");
        };
        Device::DiodePair {
            forward,
            reverse: Junction::new(model),
            offset: 0.0,
        }
    }

    /// This diode with another one that sees `-v - offset` when this one
    /// sees `v`: two diodes from one node to two nodes held at fixed
    /// voltages, a clamp to two rails. Their voltages are one variable, so
    /// they share one port, exactly.
    pub(crate) fn with_clamp_diode(self, model: DiodeModel, offset: f64) -> Device {
        let Device::Diode(forward) = self else {
            unreachable!("only single diodes are paired");
        };
        Device::DiodePair {
            forward,
            reverse: Junction::new(model),
            offset,
        }
    }

    pub(crate) fn bjt(model: BjtModel) -> Device {
        Device::Bjt {
            model,
            inv_bf: 1.0 / model.bf,
            inv_br: 1.0 / model.br,
            vcrit: critical_voltage(model.is, VT),
        }
    }

    /// `bulk` says whether the bulk is a terminal of its own, rather than
    /// tied to the source.
    pub(crate) fn mosfet(model: MosfetModel, bulk: bool) -> Device {
        Device::Mosfet {
            model,
            vcrit: critical_voltage(model.is, VT),
            bulk,
        }
    }

    pub(crate) fn jfet(model: JfetModel) -> Device {
        Device::Jfet {
            model,
            vcrit: critical_voltage(model.is, VT),
        }
    }

    pub(crate) fn ports(&self) -> usize {
        match self {
            Device::Diode(_) | Device::DiodePair { .. } => 1,
            Device::Bjt { model, .. } if model.varying_base() => 3,
            Device::Bjt { .. }
            | Device::Jfet { .. }
            | Device::Triode(_)
            | Device::Mosfet { bulk: false, .. } => 2,
            Device::Pentode(_) | Device::Mosfet { bulk: true, .. } => 3,
        }
    }

    /// Whether the device stores charge: its currents then depend on how
    /// fast its voltages move, not only on where they are.
    pub(crate) fn stores_charge(&self) -> bool {
        match self {
            Device::Diode(junction) => junction.stores_charge(),
            Device::DiodePair {
                forward, reverse, ..
            } => forward.stores_charge() || reverse.stores_charge(),
            Device::Bjt { model, .. } => {
                model.tf > 0.0 || model.tr > 0.0 || model.be.cj0 > 0.0 || model.bc.cj0 > 0.0
            }
            Device::Jfet { model, .. } => model.gs.cj0 > 0.0 || model.gd.cj0 > 0.0,
            Device::Mosfet { .. } | Device::Triode(_) | Device::Pentode(_) => false,
        }
    }

    /// Charge `q` stored on each port at port voltages `v`, and the
    /// capacitances `c` between them (row-major, `c[3 * row + col]`). Only
    /// the entries of the device's own ports are written.
    #[inline]
    pub(crate) fn charge(&self, v: &[f64], q: &mut [f64], c: &mut [f64; 9]) {
        match *self {
            Device::Diode(junction) => (q[0], c[0]) = junction.charge(v[0]),
            Device::DiodePair {
                forward,
                reverse,
                offset,
            } => {
                let (fq, fc) = forward.charge(v[0]);
                let (rq, rc) = reverse.charge(-v[0] - offset);
                q[0] = fq - rq;
                c[0] = fc + rc;
            }
            Device::Bjt {
                model,
                inv_bf,
                inv_br,
                ..
            } => {
                let (be, c_be) = model.be.at(v[0]);
                let (bc, c_bc) = model.bc.at(v[1]);
                let (rev, gr) = junction(v[1], model.is, model.nr * VT);
                // The forward diffusion charge is the transit time times
                // the forward current; SPICE divides it by the base charge,
                // as it does the transport current, once the junction
                // conducts, and lets the transit time grow with the
                // current and the collector voltage.
                let g = gummel_poon(&model, inv_bf, inv_br, v[0], v[1]);
                let (diff, d_be, d_bc) = if model.tf > 0.0 && v[0] > 0.0 {
                    let (mut grow, mut grow_be, mut grow_bc) = (0.0, 0.0, 0.0);
                    if model.xtf > 0.0 {
                        let e = math::exp(v[1] * model.inv_vtf);
                        let (t, dt) = if model.itf > 0.0 {
                            let sum = g.cbe + model.itf;
                            (g.cbe / sum, g.gbe * model.itf / (sum * sum))
                        } else {
                            (1.0, 0.0)
                        };
                        grow = model.xtf * e * t * t;
                        grow_be = model.xtf * e * 2.0 * t * dt;
                        grow_bc = grow * model.inv_vtf;
                    }
                    let diff = model.tf * g.cbe * (1.0 + grow) / g.qb;
                    (
                        diff,
                        model.tf * (g.gbe * (1.0 + grow) + g.cbe * grow_be) / g.qb
                            - diff * g.dqb_be / g.qb,
                        model.tf * g.cbe * grow_bc / g.qb - diff * g.dqb_bc / g.qb,
                    )
                } else {
                    (model.tf * g.cbe, model.tf * g.gbe, 0.0)
                };
                q[0] = be + diff;
                q[1] = bc + model.tr * rev;
                c[0] = c_be + d_be;
                c[1] = d_bc;
                c[3] = 0.0;
                c[4] = c_bc + model.tr * gr;
                if model.varying_base() {
                    q[2] = 0.0;
                    c[2] = 0.0;
                    c[5] = 0.0;
                    c[6] = 0.0;
                    c[7] = 0.0;
                    c[8] = 0.0;
                }
            }
            Device::Jfet { model, .. } => {
                (q[0], c[0]) = model.gs.at(v[0]);
                (q[1], c[4]) = model.gd.at(v[1]);
                c[1] = 0.0;
                c[3] = 0.0;
            }
            Device::Mosfet { .. } | Device::Triode(_) | Device::Pentode(_) => {}
        }
    }

    /// Port currents `i` and Jacobian `j` (row-major, `j[3 * row + col]`)
    /// at port voltages `v`. Only the entries of the device's own ports are
    /// written.
    #[inline]
    pub(crate) fn eval(&self, v: &[f64], i: &mut [f64], j: &mut [f64; 9]) {
        match *self {
            Device::Diode(d) => {
                let (id, gd) = d.current(v[0]);
                i[0] = id;
                j[0] = gd;
            }
            Device::DiodePair {
                forward,
                reverse,
                offset,
            } => {
                let (fi, fg) = forward.current(v[0]);
                let (ri, rg) = reverse.current(-v[0] - offset);
                i[0] = fi - ri;
                j[0] = fg + rg;
            }
            Device::Bjt {
                model,
                inv_bf,
                inv_br,
                ..
            } => {
                let g = gummel_poon(&model, inv_bf, inv_br, v[0], v[1]);
                i[0] = g.i[0];
                i[1] = g.i[1];
                j[0] = g.j[0];
                j[1] = g.j[1];
                j[3] = g.j[2];
                j[4] = g.j[3];
                if model.varying_base() {
                    // The base current crosses the base resistance, which
                    // it lowers. `rb` itself is a resistor of the circuit,
                    // so that the internal base is never tied to the rest by
                    // the junctions alone; this port carries what the lower
                    // resistance lets through on top of it.
                    let (rx, d_ib, d_qb) = base_resistance(&model, g.ib, g.qb);
                    let k = -v[2] / (rx * rx);
                    i[2] = v[2] * (1.0 / rx - 1.0 / model.rb);
                    j[2] = 0.0;
                    j[5] = 0.0;
                    j[6] = k * (d_ib * g.dib_be + d_qb * g.dqb_be);
                    j[7] = k * (d_ib * g.dib_bc + d_qb * g.dqb_bc);
                    j[8] = 1.0 / rx - 1.0 / model.rb;
                }
            }
            Device::Jfet { model, .. } => {
                let (igs, ggs) = junction(v[0], model.is, VT);
                let (igd, ggd) = junction(v[1], model.is, VT);
                let (id, gm, gds) =
                    symmetric_channel(model.vto, model.beta, model.lambda, v[0], v[0] - v[1]);
                // In terms of the two port voltages, `vds = vgs - vgd`.
                let (d_gs, d_gd) = (gm + gds, -gds);
                // The drain current flows drain to source: into the
                // gate-source port and out of the gate-drain one.
                i[0] = igs + id;
                i[1] = igd - id;
                j[0] = ggs + d_gs;
                j[1] = d_gd;
                j[3] = -d_gs;
                j[4] = ggd - d_gd;
            }
            Device::Mosfet { model, bulk, .. } => {
                // A P channel is an N channel seen with every voltage
                // reversed, its threshold included.
                let vto = if model.p_channel {
                    -model.vto
                } else {
                    model.vto
                };
                let (id, gm, gds) = symmetric_channel(vto, model.beta, model.lambda, v[0], v[1]);
                // The bulk makes a diode with the source and one with the
                // drain. Tied to the source, only the second is left: the
                // body diode, which conducts when the drain goes below.
                let vbs = if bulk { v[2] } else { 0.0 };
                let (ibd, gbd) = junction(vbs - v[1], model.is, VT);
                i[0] = 0.0;
                i[1] = id - ibd;
                j[0] = 0.0;
                j[1] = 0.0;
                j[3] = gm;
                j[4] = gds + gbd;
                if bulk {
                    let (ibs, gbs) = junction(vbs, model.is, VT);
                    i[2] = ibs + ibd;
                    j[2] = 0.0;
                    j[5] = -gbd;
                    j[6] = 0.0;
                    j[7] = -gbd;
                    j[8] = gbs + gbd;
                }
            }
            Device::Triode(TriodeModel::DempwolfZolzer {
                g,
                mu,
                gamma,
                c,
                gg,
                xi,
                cg,
                ig0,
            }) => {
                let (sg, dsg) = softplus(cg * v[0]);
                let (pg, dpg) = power(sg / cg, xi);
                let (grid, d_grid) = (gg * pg + ig0, gg * dpg * dsg);
                let (sk, dsk) = softplus(c * (v[1] / mu + v[0]));
                let (pk, dpk) = power(sk / c, gamma);
                let (cathode, d_cathode) = (g * pk, g * dpk * dsk);
                i[0] = grid;
                i[1] = cathode - grid;
                j[0] = d_grid;
                j[1] = 0.0;
                j[3] = d_cathode - d_grid;
                j[4] = d_cathode / mu;
            }
            Device::Triode(TriodeModel::ChildLangmuir { mu, k }) => {
                let (p, dp) = power(mu * v[0] + v[1], 1.5);
                i[0] = 0.0;
                i[1] = k * p;
                j[0] = 0.0;
                j[1] = 0.0;
                j[3] = k * dp * mu;
                j[4] = k * dp;
            }
            Device::Pentode(m) => {
                let (vg, vs, vp) = (v[0], v[1], v[2]);
                // Control grid: nothing, a parabolic knee, then a resistor.
                let (grid, d_grid) = if vg < m.vg - m.kn {
                    (0.0, 0.0)
                } else if vg > m.vg + m.kn {
                    ((vg - m.vg) / m.rgk, 1.0 / m.rgk)
                } else {
                    let (a, b, c) = m.knee();
                    (a * vg * vg + b * vg + c, 2.0 * a * vg + b)
                };
                let (screen, d_screen) = power(vs / m.mu + vg, m.ex);
                let (screen, d_screen) = (screen / m.kg2, d_screen / m.kg2);
                // Plate: Koren's space current, shaped by the plate voltage.
                let (mut plate, mut d_g, mut d_s, mut d_p) = (0.0, 0.0, 0.0, 0.0);
                if vs > 0.0 && vp > 0.0 {
                    let (sp, dsp) = softplus(m.kp * (1.0 / m.mu + vg / vs));
                    let e1 = vs / m.kp * sp;
                    let (space, d_space) = power(e1, m.ex);
                    let (space, d_space) = (2.0 * space / m.kg1, 2.0 * d_space / m.kg1);
                    let x = vp / m.kvb;
                    let shape = x.atan();
                    plate = space * shape;
                    d_g = d_space * dsp * shape;
                    d_s = d_space * (sp / m.kp - dsp * vg / vs) * shape;
                    d_p = space / (m.kvb * (1.0 + x * x));
                }
                i[0] = grid;
                i[1] = screen;
                i[2] = plate;
                *j = [
                    d_grid,
                    0.0,
                    0.0,
                    d_screen,
                    d_screen / m.mu,
                    0.0,
                    d_g,
                    d_s,
                    d_p,
                ];
            }
        }
    }

    /// Limit the Newton update of one of the device's port voltages.
    #[inline]
    pub(crate) fn limit(&self, port: usize, new: f64, old: f64) -> f64 {
        match *self {
            Device::Diode(d) => d.limit(new, old),
            Device::DiodePair {
                forward,
                reverse,
                offset,
            } => {
                // Limited as the diode nearer conduction.
                if new >= -0.5 * offset {
                    forward.limit(new, old)
                } else {
                    -reverse.limit(-new - offset, -old - offset) - offset
                }
            }
            Device::Bjt { .. } if port == 2 => new,
            Device::Bjt { vcrit, .. } | Device::Jfet { vcrit, .. } => {
                limit_junction(new, old, VT, vcrit)
            }
            // The body diode sees the drain-source voltage upside down.
            Device::Mosfet {
                vcrit, bulk: false, ..
            } if port == 1 => -limit_junction(-new, -old, VT, vcrit),
            Device::Mosfet { vcrit, .. } if port == 2 => limit_junction(new, old, VT, vcrit),
            Device::Mosfet { .. } => new,
            // The plate current has a corner where the plate crosses the
            // cathode: no current and no slope below, a steep rise above.
            // A step across it is stopped just past the corner, so the next
            // one is computed with the slope of the side it landed on;
            // otherwise Newton can bounce between the two sides forever.
            Device::Pentode(_) if port == 2 => {
                if (old > PLATE_CORNER && new <= 0.0) || (old <= 0.0 && new > PLATE_CORNER) {
                    PLATE_CORNER
                } else if old > 0.0 && new <= 0.0 {
                    -PLATE_CORNER
                } else {
                    limit_tube(new, old)
                }
            }
            // Everything else in a tube is a smooth power law.
            Device::Triode(_) | Device::Pentode(_) => limit_tube(new, old),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junction_is_continuous_and_its_slope_matches() {
        let (is, nvt) = (1e-12, 1.3 * VT);
        for &v in &[
            -5.0,
            -1.0,
            -3.0 * nvt,
            -0.05,
            0.0,
            0.3,
            0.7,
            80.0 * nvt,
            3.0,
        ] {
            let h = 1e-7;
            let (lo, _) = junction(v - h, is, nvt);
            let (hi, _) = junction(v + h, is, nvt);
            let (mid, g) = junction(v, is, nvt);
            assert!((hi - lo).abs() < 1e-3 * (mid.abs() + is), "jump at {v}");
            let numeric = (hi - lo) / (2.0 * h);
            // The reverse tail's slope is far below 1e-12 A/V: compare loosely there.
            assert!(
                (numeric - g).abs() <= 1e-4 * g.abs() + 1e-12,
                "slope at {v}: {numeric} vs {g}"
            );
        }
        assert_eq!(junction(0.0, is, nvt).0, 0.0);
    }

    #[test]
    fn bjt_jacobian_matches_finite_differences() {
        let q = Device::bjt(BC);
        for v in [[0.65, -5.0], [0.7, 0.6], [-1.0, -1.0], [0.2, 0.68]] {
            let (mut i0, mut j) = ([0.0; 2], [0.0; 9]);
            q.eval(&v, &mut i0, &mut j);
            for c in 0..2 {
                let h = 1e-7;
                let (mut lo, mut hi) = (v, v);
                lo[c] -= h;
                hi[c] += h;
                let (mut il, mut ih, mut scratch) = ([0.0; 2], [0.0; 2], [0.0; 9]);
                q.eval(&lo, &mut il, &mut scratch);
                q.eval(&hi, &mut ih, &mut scratch);
                for r in 0..2 {
                    let numeric = (ih[r] - il[r]) / (2.0 * h);
                    let exact = j[3 * r + c];
                    assert!(
                        (numeric - exact).abs() <= 1e-5 * exact.abs() + 1e-11,
                        "d i{r} / d v{c} at {v:?}: {numeric} vs {exact}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_diode_pair_is_the_sum_of_its_two_diodes() {
        let (a, b) = (
            Device::diode(plain(2e-9, 1.7)),
            Device::diode(plain(5e-8, 1.3)),
        );
        let pair = a.with_reverse_diode(plain(5e-8, 1.3));
        for v in [-0.6, -0.1, 0.0, 0.05, 0.55] {
            let (mut ia, mut ib, mut ip, mut j) = ([0.0], [0.0], [0.0], [0.0; 9]);
            a.eval(&[v], &mut ia, &mut j);
            let ga = j[0];
            b.eval(&[-v], &mut ib, &mut j);
            let gb = j[0];
            pair.eval(&[v], &mut ip, &mut j);
            assert_eq!(ip[0], ia[0] - ib[0]);
            assert_eq!(j[0], ga + gb);
        }
        // Limiting acts on whichever diode the step drives into conduction.
        assert!(pair.limit(0, 5.0, 0.3) < 1.0);
        assert!(pair.limit(0, -5.0, -0.3) > -1.0);
        assert_eq!(pair.limit(0, 0.31, 0.3), 0.31);
    }

    /// Compare a device's Jacobian with central differences at `v`.
    fn check_jacobian(device: Device, v: &[f64]) {
        let d = device.ports();
        let (mut i0, mut j) = ([0.0; 3], [0.0; 9]);
        device.eval(v, &mut i0[..d], &mut j);
        for c in 0..d {
            let h = 1e-6;
            let (mut lo, mut hi) = (v.to_vec(), v.to_vec());
            lo[c] -= h;
            hi[c] += h;
            let (mut il, mut ih, mut scratch) = ([0.0; 3], [0.0; 3], [0.0; 9]);
            device.eval(&lo, &mut il[..d], &mut scratch);
            device.eval(&hi, &mut ih[..d], &mut scratch);
            for r in 0..d {
                let numeric = (ih[r] - il[r]) / (2.0 * h);
                let exact = j[3 * r + c];
                assert!(
                    (numeric - exact).abs() <= 1e-5 * exact.abs() + 1e-10,
                    "{device:?}: d i{r} / d v{c} at {v:?}: {numeric} vs {exact}"
                );
            }
        }
    }

    const J201: JfetModel = JfetModel {
        p_channel: false,
        vto: -2.0,
        beta: 1.3e-3,
        lambda: 4e-3,
        is: 1e-14,
        gs: Depletion::NONE,
        gd: Depletion::NONE,
    };

    const BC: BjtModel = BjtModel {
        pnp: false,
        is: 1e-14,
        bf: 200.0,
        br: 2.0,
        nf: 1.0,
        nr: 1.0,
        ise: 0.0,
        ne: 1.5,
        isc: 0.0,
        nc: 2.0,
        inv_vaf: 0.0,
        inv_var: 0.0,
        inv_ikf: 0.0,
        inv_ikr: 0.0,
        tf: 0.0,
        tr: 0.0,
        xtf: 0.0,
        inv_vtf: 0.0,
        itf: 0.0,
        be: Depletion::NONE,
        bc: Depletion::NONE,
        rb: 0.0,
        rbm: 0.0,
        irb: 0.0,
        re: 0.0,
        rc: 0.0,
    };

    const LAYER: Depletion = Depletion {
        cj0: 4e-12,
        vj: 0.75,
        m: 0.33,
        fc: 0.5,
    };

    fn plain(is: f64, n: f64) -> DiodeModel {
        DiodeModel {
            is,
            n,
            tt: 0.0,
            depletion: Depletion::NONE,
            bv: 0.0,
            ibv: 1e-3,
            rs: 0.0,
        }
    }

    /// Compare a device's capacitances with central differences of its
    /// charges at `v`.
    fn check_capacitances(device: Device, v: &[f64]) {
        let d = device.ports();
        let (mut q, mut c) = ([0.0; 3], [0.0; 9]);
        device.charge(v, &mut q[..d], &mut c);
        for col in 0..d {
            let h = 1e-6;
            let (mut lo, mut hi) = (v.to_vec(), v.to_vec());
            lo[col] -= h;
            hi[col] += h;
            let (mut ql, mut qh, mut scratch) = ([0.0; 3], [0.0; 3], [0.0; 9]);
            device.charge(&lo, &mut ql[..d], &mut scratch);
            device.charge(&hi, &mut qh[..d], &mut scratch);
            for r in 0..d {
                let numeric = (qh[r] - ql[r]) / (2.0 * h);
                let exact = c[3 * r + col];
                assert!(
                    (numeric - exact).abs() <= 1e-5 * exact.abs() + 1e-18,
                    "{device:?}: d q{r} / d v{col} at {v:?}: {numeric} vs {exact}"
                );
            }
        }
    }

    #[test]
    fn depletion_capacitance_follows_spice() {
        // At zero bias the capacitance is `cj0`, it falls in reverse, and
        // charge and capacitance are continuous where the tangent takes over.
        assert_eq!(LAYER.at(0.0), (0.0, 4e-12));
        let reverse = LAYER.at(-5.0).1;
        assert!((reverse - 4e-12 * (1.0f64 + 5.0 / 0.75).powf(-0.33)).abs() < 1e-24);
        let knee = 0.5 * 0.75;
        let (below, above) = (LAYER.at(knee - 1e-9), LAYER.at(knee + 1e-9));
        assert!((below.0 - above.0).abs() < 1e-19, "{below:?} {above:?}");
        assert!((below.1 - above.1).abs() < 1e-19, "{below:?} {above:?}");
        assert!(LAYER.at(0.7).1 > LAYER.at(knee).1);
        assert_eq!(Depletion::NONE.at(0.3), (0.0, 0.0));
    }

    #[test]
    fn stored_charges_and_their_capacitances() {
        let slow = Device::diode(DiodeModel {
            tt: 5e-6,
            depletion: LAYER,
            ..plain(1e-9, 1.8)
        });
        assert!(slow.stores_charge());
        assert!(!Device::diode(plain(1e-9, 1.8)).stores_charge());
        for v in [-4.0, 0.0, 0.3, 0.5, 0.7] {
            check_capacitances(slow, &[v]);
            check_capacitances(slow.with_reverse_diode(plain(1e-9, 1.8)), &[v]);
        }
        // Forward biased, the charge is the transit time times the current.
        let (mut i, mut q, mut scratch) = ([0.0], [0.0], [0.0; 9]);
        slow.eval(&[0.6], &mut i, &mut scratch);
        slow.charge(&[0.6], &mut q, &mut scratch);
        assert!((q[0] - 5e-6 * i[0] - LAYER.at(0.6).0).abs() < 1e-18);

        let q = Device::bjt(BjtModel {
            inv_vaf: 1.0 / 80.0,
            inv_var: 1.0 / 20.0,
            tf: 4e-10,
            tr: 5e-8,
            be: LAYER,
            bc: LAYER,
            ..BC
        });
        assert!(q.stores_charge() && !Device::bjt(BC).stores_charge());
        for v in [[0.65, -5.0], [0.7, 0.6], [-1.0, -1.0], [0.2, 0.68]] {
            check_capacitances(q, &v);
            check_jacobian(q, &v);
        }
        let j = Device::jfet(JfetModel {
            gs: LAYER,
            gd: LAYER,
            ..J201
        });
        assert!(j.stores_charge() && !Device::jfet(J201).stores_charge());
        for v in [[-1.0, -6.0], [0.5, 0.45]] {
            check_capacitances(j, &v);
        }
    }

    /// Nexperia's BC850C (42/2018), the parameters this crate simulates.
    const BC850C: BjtModel = BjtModel {
        is: 1.641e-14,
        nf: 0.9969,
        ise: 1.151e-16,
        ne: 1.208,
        bf: 509.0,
        inv_ikf: 1.0 / 0.0863,
        inv_vaf: 1.0 / 66.64,
        nr: 0.9953,
        isc: 1.068e-14,
        nc: 1.357,
        br: 9.832,
        inv_ikr: 1.0 / 0.1524,
        inv_var: 1.0 / 25.0,
        rb: 360.0,
        irb: 2.5e-5,
        rbm: 0.8,
        re: 0.6403,
        rc: 0.5461,
        be: Depletion {
            cj0: 1.119e-11,
            vj: 0.6755,
            m: 0.3391,
            fc: 0.9552,
        },
        tf: 5.25e-10,
        xtf: 22.74,
        inv_vtf: 1.0 / (1.44 * 2.0),
        itf: 0.368,
        bc: Depletion {
            cj0: 3.693e-12,
            vj: 0.5083,
            m: 0.3642,
            fc: 0.9552,
        },
        tr: 0.0008,
        ..BC
    };

    #[test]
    fn gummel_poon_jacobian_and_capacitances() {
        let q = Device::bjt(BC850C);
        assert_eq!(q.ports(), 3);
        for v in [
            [0.65, -5.0, 0.01],
            [0.75, 0.6, 0.2],
            [-1.0, -1.0, -0.001],
            [0.2, 0.68, 0.05],
            [0.85, -2.0, 1.0],
            [0.3, -5.0, 1e-6],
            [0.45, -5.0, 1e-4],
            [0.5, -8.9, 1e-3],
        ] {
            check_jacobian(q, &v);
            check_capacitances(q, &v);
        }
        // Without IRB the base resistance follows the base charge.
        let charge = Device::bjt(BjtModel { irb: 0.0, ..BC850C });
        for v in [[0.65, -5.0, 0.01], [0.85, -2.0, 1.0]] {
            check_jacobian(charge, &v);
        }
        // A constant base resistance is the circuit's, not a port.
        assert_eq!(
            Device::bjt(BjtModel {
                rbm: 360.0,
                ..BC850C
            })
            .ports(),
            2
        );
    }

    #[test]
    fn high_injection_and_recombination_lower_the_gain() {
        let q = Device::bjt(BjtModel {
            rb: 0.0,
            rbm: 0.0,
            ..BC850C
        });
        let beta = |vbe: f64| {
            let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
            q.eval(&[vbe, vbe - 5.0], &mut i, &mut j);
            -i[1] / (i[0] + i[1])
        };
        // The gain peaks in the middle: recombination takes it at low
        // current, high injection at high current.
        let (low, mid, high) = (beta(0.4), beta(0.65), beta(0.85));
        assert!(mid > low && mid > high, "{low} {mid} {high}");
        assert!(mid > 400.0 && mid < 700.0, "{mid}");
    }

    #[test]
    fn breakdown_carries_ibv_at_bv() {
        let d = Device::diode(DiodeModel {
            bv: 110.0,
            ibv: 1e-4,
            ..plain(4.352e-9, 1.906)
        });
        let (mut i, mut j) = ([0.0], [0.0; 9]);
        d.eval(&[-110.0], &mut i, &mut j);
        // SPICE places the knee so that the exponential and the slope of
        // the saturation current, `is (xbv / vt - 1)`, carry `ibv`.
        let Device::Diode(junction) = d else { panic!() };
        let slope = 4.352e-9 * (junction.breakdown / VT - 1.0);
        assert!(((slope - i[0]) / 1e-4 - 1.0).abs() < 1e-3, "{}", i[0]);
        check_jacobian(d, &[-111.0]);
        check_jacobian(d, &[-50.0]);
        // A step far past the knee is limited, as a forward one is.
        assert!(d.limit(0, -200.0, -109.0) > -115.0);
    }

    #[test]
    fn early_effect_tilts_the_collector_curves() {
        let q = Device::bjt(BjtModel {
            inv_vaf: 1.0 / 100.0,
            ..BC
        });
        let (mut flat, mut tilted, mut j) = ([0.0; 2], [0.0; 2], [0.0; 9]);
        // 10 V across the collector junction: a tenth more collector current.
        Device::bjt(BC).eval(&[0.65, -10.0], &mut flat, &mut j);
        q.eval(&[0.65, -10.0], &mut tilted, &mut j);
        assert!(
            (tilted[1] / flat[1] - 1.1).abs() < 1e-6,
            "{flat:?} {tilted:?}"
        );
        // The output conductance is `ic / (vaf + vce)`-ish: not zero any more.
        assert!(j[4] > 1e-7, "{j:?}");
    }

    const N7000: MosfetModel = MosfetModel {
        p_channel: false,
        vto: 2.0,
        beta: 0.05,
        lambda: 0.01,
        is: 1e-14,
    };

    #[test]
    fn mosfet_regions_body_diode_and_bulk() {
        let m = Device::mosfet(N7000, false);
        assert_eq!(m.ports(), 2);
        // (vgs, vds): cutoff, saturation, linear, reversed, body diode.
        for v in [
            [1.0, 5.0],
            [3.0, 5.0],
            [4.0, 0.5],
            [3.0, -0.3],
            [0.0, -0.65],
        ] {
            check_jacobian(m, &v);
        }
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        // Saturation: id = beta (vgs - vto)^2 (1 + lambda vds); no gate current.
        m.eval(&[3.0, 5.0], &mut i, &mut j);
        assert!((i[1] - 0.05 * 1.05).abs() < 1e-9, "{i:?}");
        assert_eq!(i[0], 0.0);
        m.eval(&[1.0, 5.0], &mut i, &mut j);
        assert!(i[1].abs() < 1e-12, "{i:?}");
        // Off, with the drain below the source: the body diode conducts.
        m.eval(&[0.0, -0.65], &mut i, &mut j);
        assert!(i[1] < -1e-5, "{i:?}");
        assert!(m.limit(1, -5.0, -0.3) > -1.0);
        assert_eq!(m.limit(0, 50.0, 0.0), 50.0);

        // With its own bulk terminal: the same channel, two junctions.
        let four = Device::mosfet(N7000, true);
        assert_eq!(four.ports(), 3);
        for v in [
            [3.0, 5.0, -1.0],
            [3.0, -0.3, 0.2],
            [0.0, -0.65, 0.5],
            [4.0, 0.5, 0.6],
        ] {
            check_jacobian(four, &v);
        }
        let mut k = [0.0; 3];
        four.eval(&[3.0, 5.0, 0.0], &mut k, &mut j);
        m.eval(&[3.0, 5.0], &mut i, &mut j);
        assert!((k[1] - i[1]).abs() < 1e-15 && k[2].abs() < 1e-12, "{k:?}");

        // A P channel is the same device upside down.
        let p = Device::mosfet(
            MosfetModel {
                p_channel: true,
                vto: -2.0,
                ..N7000
            },
            false,
        );
        p.eval(&[3.0, 5.0], &mut k[..2], &mut j);
        assert_eq!(k[1], i[1]);
    }

    #[test]
    fn jfet_regions_and_symmetry() {
        let q = Device::jfet(J201);
        // (vgs, vgd): cutoff, saturation, linear, inverted, forward gate.
        for v in [
            [-3.0, -8.0],
            [-1.0, -6.0],
            [-0.5, -0.9],
            [-0.9, -0.5],
            [0.5, 0.45],
        ] {
            check_jacobian(q, &v);
        }
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        // Saturation: id = beta (vgs - vto)^2 (1 + lambda vds), no gate current.
        q.eval(&[-1.0, -6.0], &mut i, &mut j);
        let want = 1.3e-3 * (1.0 + 4e-3 * 5.0);
        assert!(
            (i[0] - want).abs() < 1e-9 && (i[1] + want).abs() < 1e-9,
            "{i:?}"
        );
        // Cutoff.
        q.eval(&[-3.0, -8.0], &mut i, &mut j);
        assert!(i[0].abs() < 1e-12 && i[1].abs() < 1e-12, "{i:?}");
        // Swapping drain and source reverses the current.
        let (mut a, mut b) = ([0.0; 2], [0.0; 2]);
        q.eval(&[-0.5, -0.9], &mut a, &mut j);
        q.eval(&[-0.9, -0.5], &mut b, &mut j);
        assert!((a[0] - b[1]).abs() < 1e-15 && (a[1] - b[0]).abs() < 1e-15);
    }

    // Dempwolf and Zölzer, DAFx-11, Table 1, RSD-1.
    const ECC83: TriodeModel = TriodeModel::DempwolfZolzer {
        g: 2.242e-3,
        mu: 103.2,
        gamma: 1.26,
        c: 3.4,
        gg: 6.177e-4,
        xi: 1.314,
        cg: 9.901,
        ig0: 8.025e-8,
    };

    #[test]
    fn triode_models() {
        let t = Device::Triode(ECC83);
        // (vgk, vpk): typical bias, cutoff, grid conduction, low plate.
        for v in [
            [-1.5, 250.0],
            [-8.0, 300.0],
            [0.8, 120.0],
            [-0.2, 5.0],
            [100.0, 300.0],
        ] {
            check_jacobian(t, &v);
        }
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        // A 12AX7 at -1.5 V and 250 V draws a few milliamps and next to no
        // grid current.
        t.eval(&[-1.5, 250.0], &mut i, &mut j);
        assert!(i[1] > 0.5e-3 && i[1] < 5e-3, "{i:?}");
        assert!(i[0] < 1e-6, "{i:?}");
        t.eval(&[-8.0, 300.0], &mut i, &mut j);
        assert!(i[1].abs() < 1e-6, "{i:?}");

        let cl = Device::Triode(TriodeModel::ChildLangmuir {
            mu: 44.16,
            k: 1.73e-6,
        });
        for v in [[-2.0, 200.0], [-10.0, 100.0], [1.0, 50.0]] {
            check_jacobian(cl, &v);
        }
        cl.eval(&[-2.0, 200.0], &mut i, &mut j);
        assert!((i[1] - 1.73e-6 * (200.0f64 - 88.32).powf(1.5)).abs() < 1e-12);
        assert_eq!(i[0], 0.0);
    }

    #[test]
    fn pentode_model() {
        let model = PentodeModel {
            mu: 10.7,
            ex: 1.31,
            kg1: 1672.0,
            kg2: 4500.0,
            kp: 41.16,
            kvb: 12.7,
            rgk: 2e4,
            vg: 13.0,
            kn: 3.0,
        };
        let p = Device::Pentode(model);
        // (grid, screen, plate): bias, cutoff, low plate, knee, grid conduction.
        for v in [
            [-12.0, 250.0, 250.0],
            [-40.0, 250.0, 300.0],
            [-5.0, 250.0, 10.0],
            [12.0, 200.0, 150.0],
            [20.0, 200.0, 150.0],
        ] {
            check_jacobian(p, &v);
        }
        let (mut i, mut j) = ([0.0; 3], [0.0; 9]);
        // A 6V6 at -12.5 V, 250 V on screen and plate: about 45 mA of plate
        // current, a few mA of screen current, no grid current.
        p.eval(&[-12.5, 250.0, 250.0], &mut i, &mut j);
        assert!(i[2] > 30e-3 && i[2] < 60e-3, "{i:?}");
        assert!(i[1] > 1e-3 && i[1] < 10e-3, "{i:?}");
        assert_eq!(i[0], 0.0);
        // The knee is continuous at both ends.
        let (a, b, c) = model.knee();
        let at = |v: f64| a * v * v + b * v + c;
        assert!(at(10.0).abs() < 1e-12 && (at(16.0) - 3.0 / 2e4).abs() < 1e-12);
        // A step across the plate corner stops just past it, on the far side
        // first, and is let through once it starts from the corner.
        assert_eq!(p.limit(2, -200.0, 700.0), PLATE_CORNER);
        assert_eq!(p.limit(2, 700.0, -200.0), PLATE_CORNER);
        assert_eq!(p.limit(2, -200.0, PLATE_CORNER), -PLATE_CORNER);
        assert_eq!(p.limit(2, -200.0, -PLATE_CORNER), -200.0);
        assert_eq!(p.limit(2, 300.0, 250.0), 300.0);
        // Away from the corner a step passes whole up to TUBE_STEP volts,
        // and a flight is held to that much of the way.
        assert_eq!(p.limit(0, -200.0, 5.0), 5.0 - TUBE_STEP);
        assert_eq!(p.limit(2, 700.0, 300.0), 300.0 + TUBE_STEP);
        assert_eq!(p.limit(0, -150.0, 5.0), -150.0);
        // No plate current with the plate or the screen at or below the cathode.
        p.eval(&[-5.0, 250.0, -1.0], &mut i, &mut j);
        assert_eq!(i[2], 0.0);
    }

    #[test]
    fn forward_active_bjt_has_the_expected_gain() {
        let q = Device::bjt(BC);
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        q.eval(&[0.65, -5.0], &mut i, &mut j);
        // Base current is the sum of both ports, collector current is minus
        // the base-collector port current.
        let (ib, ic) = (i[0] + i[1], -i[1]);
        assert!(((ic / ib) - 200.0).abs() < 0.01, "beta {}", ic / ib);
    }
}
