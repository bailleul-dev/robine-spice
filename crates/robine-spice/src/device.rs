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

    pub(crate) fn ports(&self) -> usize {
        match self {
            Device::Diode { .. } | Device::DiodePair { .. } => 1,
            Device::Bjt { .. } => 2,
        }
    }

    /// Port currents `i` and Jacobian `j` (row-major, `j[2 * row + col]`)
    /// at port voltages `v`.
    #[inline]
    pub(crate) fn eval(&self, v: &[f64], i: &mut [f64], j: &mut [f64; 4]) {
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
                j[2] = -gf;
                j[3] = gr * inv_br + gr;
            }
        }
    }

    /// Limit the Newton update of one port voltage.
    #[inline]
    pub(crate) fn limit(&self, new: f64, old: f64) -> f64 {
        match *self {
            Device::Diode { nvt, vcrit, .. } => limit_junction(new, old, nvt, vcrit),
            Device::DiodePair { forward, reverse } => {
                if new >= 0.0 {
                    limit_junction(new, old, forward.nvt, forward.vcrit)
                } else {
                    -limit_junction(-new, -old, reverse.nvt, reverse.vcrit)
                }
            }
            Device::Bjt { vcrit, .. } => limit_junction(new, old, VT, vcrit),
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
            let (mut i0, mut j) = ([0.0; 2], [0.0; 4]);
            q.eval(&v, &mut i0, &mut j);
            for c in 0..2 {
                let h = 1e-7;
                let (mut lo, mut hi) = (v, v);
                lo[c] -= h;
                hi[c] += h;
                let (mut il, mut ih, mut scratch) = ([0.0; 2], [0.0; 2], [0.0; 4]);
                q.eval(&lo, &mut il, &mut scratch);
                q.eval(&hi, &mut ih, &mut scratch);
                for r in 0..2 {
                    let numeric = (ih[r] - il[r]) / (2.0 * h);
                    let exact = j[2 * r + c];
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
            let (mut ia, mut ib, mut ip, mut j) = ([0.0], [0.0], [0.0], [0.0; 4]);
            a.eval(&[v], &mut ia, &mut j);
            let ga = j[0];
            b.eval(&[-v], &mut ib, &mut j);
            let gb = j[0];
            pair.eval(&[v], &mut ip, &mut j);
            assert_eq!(ip[0], ia[0] - ib[0]);
            assert_eq!(j[0], ga + gb);
        }
        // Limiting acts on whichever diode the step drives into conduction.
        assert!(pair.limit(5.0, 0.3) < 1.0);
        assert!(pair.limit(-5.0, -0.3) > -1.0);
        assert_eq!(pair.limit(0.31, 0.3), 0.31);
    }

    #[test]
    fn forward_active_bjt_has_the_expected_gain() {
        let q = Device::bjt(1e-14, 200.0, 2.0);
        let (mut i, mut j) = ([0.0; 2], [0.0; 4]);
        q.eval(&[0.65, -5.0], &mut i, &mut j);
        // Base current is the sum of both ports, collector current is minus
        // the base-collector port current.
        let (ib, ic) = (i[0] + i[1], -i[1]);
        assert!(((ic / ib) - 200.0).abs() < 0.01, "beta {}", ic / ib);
    }
}
