//! Nonlinear devices, written the way SPICE writes them so that ngspice can
//! serve as the reference: same junction law, same temperature, same `GMIN`.
//!
//! A device is a set of two-terminal ports. Given its port voltages it
//! returns the current through each port and the Jacobian between them.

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
            let knee = EXP_KNEE.exp();
            (knee * (1.0 + x - EXP_KNEE), knee)
        } else {
            let e = x.exp();
            (e, e)
        };
        (is * (e - 1.0), is * de / nvt)
    } else {
        let arg = 3.0 * nvt / (v * std::f64::consts::E);
        let arg = arg * arg * arg;
        (-is * (1.0 + arg), is * 3.0 * arg / v)
    }
}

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

/// Parameters of one junction.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Junction {
    is: f64,
    nvt: f64,
    vcrit: f64,
}

/// Drain current of a JFET in normal mode (`vds >= 0`) with its derivatives
/// with respect to `vgs` and `vds`.
#[inline]
fn channel(m: &JfetModel, vgs: f64, vds: f64) -> (f64, f64, f64) {
    let over = vgs - m.vto;
    if over <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let slope = m.beta * (1.0 + m.lambda * vds);
    if over >= vds {
        // Linear region.
        let shape = vds * (2.0 * over - vds);
        (
            slope * shape,
            slope * 2.0 * vds,
            m.beta * m.lambda * shape + slope * 2.0 * (over - vds),
        )
    } else {
        // Saturation.
        let shape = over * over;
        (slope * shape, slope * 2.0 * over, m.beta * m.lambda * shape)
    }
}

/// `ln(1 + e^x)` and its derivative, the logistic function, without
/// overflow.
#[inline]
fn softplus(x: f64) -> (f64, f64) {
    if x > 40.0 {
        (x, 1.0)
    } else {
        let e = x.exp();
        (e.ln_1p(), e / (1.0 + e))
    }
}

/// `x^p` and its derivative for `x >= 0`, both zero at zero.
#[inline]
fn power(x: f64, p: f64) -> (f64, f64) {
    if x > 0.0 {
        let y = x.powf(p);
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
    Diode { is: f64, nvt: f64, vcrit: f64 },
    /// One port carrying two diodes back to back: `forward` conducts for a
    /// positive port voltage, `reverse` for a negative one.
    DiodePair {
        forward: Junction,
        reverse: Junction,
    },
    /// Two ports: base-emitter then base-collector (reversed for a PNP, so
    /// the same equations serve both polarities).
    Bjt {
        is: f64,
        inv_bf: f64,
        inv_br: f64,
        vcrit: f64,
    },
    /// Two ports: gate-source then gate-drain (reversed for a P channel).
    Jfet { model: JfetModel, vcrit: f64 },
    /// Two ports: grid-cathode then plate-cathode.
    Triode(TriodeModel),
    /// Three ports: grid-cathode, screen-cathode, plate-cathode.
    Pentode(PentodeModel),
}

impl Device {
    pub(crate) fn diode(is: f64, n: f64) -> Device {
        let nvt = n * VT;
        Device::Diode {
            is,
            nvt,
            vcrit: critical_voltage(is, nvt),
        }
    }

    /// This diode with another one connected across it the other way
    /// round.
    pub(crate) fn with_reverse_diode(self, is: f64, n: f64) -> Device {
        let Device::Diode {
            is: fis,
            nvt: fnvt,
            vcrit: fvcrit,
        } = self
        else {
            unreachable!("only single diodes are paired");
        };
        let nvt = n * VT;
        Device::DiodePair {
            forward: Junction {
                is: fis,
                nvt: fnvt,
                vcrit: fvcrit,
            },
            reverse: Junction {
                is,
                nvt,
                vcrit: critical_voltage(is, nvt),
            },
        }
    }

    pub(crate) fn bjt(is: f64, bf: f64, br: f64) -> Device {
        Device::Bjt {
            is,
            inv_bf: 1.0 / bf,
            inv_br: 1.0 / br,
            vcrit: critical_voltage(is, VT),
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
            Device::Diode { .. } | Device::DiodePair { .. } => 1,
            Device::Bjt { .. } | Device::Jfet { .. } | Device::Triode(_) => 2,
            Device::Pentode(_) => 3,
        }
    }

    /// Port currents `i` and Jacobian `j` (row-major, `j[3 * row + col]`)
    /// at port voltages `v`. Only the entries of the device's own ports are
    /// written.
    #[inline]
    pub(crate) fn eval(&self, v: &[f64], i: &mut [f64], j: &mut [f64; 9]) {
        match *self {
            Device::Diode { is, nvt, .. } => {
                let (id, gd) = junction(v[0], is, nvt);
                i[0] = id;
                j[0] = gd;
            }
            Device::DiodePair { forward, reverse } => {
                let (fi, fg) = junction(v[0], forward.is, forward.nvt);
                let (ri, rg) = junction(-v[0], reverse.is, reverse.nvt);
                i[0] = fi - ri;
                j[0] = fg + rg;
            }
            Device::Bjt {
                is, inv_bf, inv_br, ..
            } => {
                // Transport model: `it` flows collector to emitter, which
                // is into the base-emitter port and out of the
                // base-collector one.
                let (fwd, gf) = junction(v[0], is, VT);
                let (rev, gr) = junction(v[1], is, VT);
                let it = fwd - rev;
                i[0] = fwd * inv_bf + it;
                i[1] = rev * inv_br - it;
                j[0] = gf * inv_bf + gf;
                j[1] = -gr;
                j[3] = -gf;
                j[4] = gr * inv_br + gr;
            }
            Device::Jfet { model, .. } => {
                let (igs, ggs) = junction(v[0], model.is, VT);
                let (igd, ggd) = junction(v[1], model.is, VT);
                // The channel is symmetric: with the drain below the
                // source the two ends trade places.
                let vds = v[0] - v[1];
                let (id, d_gs, d_gd) = if vds >= 0.0 {
                    let (id, gm, gds) = channel(&model, v[0], vds);
                    (id, gm + gds, -gds)
                } else {
                    let (id, gm, gds) = channel(&model, v[1], -vds);
                    (-id, gds, -(gm + gds))
                };
                // The drain current flows drain to source: into the
                // gate-source port and out of the gate-drain one.
                i[0] = igs + id;
                i[1] = igd - id;
                j[0] = ggs + d_gs;
                j[1] = d_gd;
                j[3] = -d_gs;
                j[4] = ggd - d_gd;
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
                let (a, b, c) = m.knee();
                let (grid, d_grid) = if vg < m.vg - m.kn {
                    (0.0, 0.0)
                } else if vg > m.vg + m.kn {
                    ((vg - m.vg) / m.rgk, 1.0 / m.rgk)
                } else {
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
            Device::Diode { nvt, vcrit, .. } => limit_junction(new, old, nvt, vcrit),
            Device::DiodePair { forward, reverse } => {
                if new >= 0.0 {
                    limit_junction(new, old, forward.nvt, forward.vcrit)
                } else {
                    -limit_junction(-new, -old, reverse.nvt, reverse.vcrit)
                }
            }
            Device::Bjt { vcrit, .. } | Device::Jfet { vcrit, .. } => {
                limit_junction(new, old, VT, vcrit)
            }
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
                    new
                }
            }
            // Everything else in a tube is a smooth power law.
            Device::Triode(_) | Device::Pentode(_) => new,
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
        let q = Device::bjt(1e-14, 200.0, 2.0);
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
        let (a, b) = (Device::diode(2e-9, 1.7), Device::diode(5e-8, 1.3));
        let pair = a.with_reverse_diode(5e-8, 1.3);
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
    };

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

    const ECC83: TriodeModel = TriodeModel::DempwolfZolzer {
        g: 2.242e-3,
        mu: 83.5,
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
        assert_eq!(p.limit(0, -200.0, 5.0), -200.0);
        // No plate current with the plate or the screen at or below the cathode.
        p.eval(&[-5.0, 250.0, -1.0], &mut i, &mut j);
        assert_eq!(i[2], 0.0);
    }

    #[test]
    fn forward_active_bjt_has_the_expected_gain() {
        let q = Device::bjt(1e-14, 200.0, 2.0);
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        q.eval(&[0.65, -5.0], &mut i, &mut j);
        // Base current is the sum of both ports, collector current is minus
        // the base-collector port current.
        let (ib, ic) = (i[0] + i[1], -i[1]);
        assert!(((ic / ib) - 200.0).abs() < 0.01, "beta {}", ic / ib);
    }
}
