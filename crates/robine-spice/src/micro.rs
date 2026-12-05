//! A small network for the law of one component.
//!
//! Every nonlinear device of a circuit is a function of its own port
//! voltages alone: a diode's current from the voltage across it, a triode's
//! grid and plate currents from its grid and plate voltages. The coupling
//! between devices (the supply that sags, the stage that loads the one
//! before it) is not in these laws but in the linear network around them,
//! which Newton's method solves exactly whatever the laws are. A
//! [`MicroNet`] replaces a law and nothing else: the solve stays Newton's,
//! so a collapsing supply collapses as it does with the analytic law, and
//! what the network must get right is a curve of two or three variables,
//! which can be sampled everywhere and checked everywhere.
//!
//! The network gives the currents and their slopes (the Jacobian Newton
//! needs), the slopes being the derivative of the network itself, so that
//! the law Newton solves is one law and its Jacobian is that law's.
//!
//! A network is only trusted inside the box of voltages it was trained on
//! and checked in ([`MicroNet::contains`]); outside it the analytic law
//! answers.

use crate::fused::Fused;
use crate::math;
use crate::Error;
use std::fmt::Write as _;

/// Most inputs a device has (a pentode's three ports).
const MAX_PORTS: usize = 3;
/// Widest hidden layer.
pub const MAX_WIDTH: usize = 32;
/// The share of its box, on each side, over which a network hands over to
/// the analytic law (see [`MicroNet::trust`]).
pub const EDGE: f64 = 0.1;
/// Lanes of the vector the layers are computed with.
const LANES: usize = 4;

#[derive(Debug, Clone, PartialEq)]
struct Layer {
    inputs: usize,
    outputs: usize,
    /// `outputs x inputs`, row-major: the file's order.
    weights: Vec<f32>,
    bias: Vec<f32>,
    /// The same, a column of `stride` values per input (zero past
    /// `outputs`): a layer is a sum of columns, each scaled by one input,
    /// which runs on whole vectors.
    columns: Vec<f64>,
    stride: usize,
}

impl Layer {
    fn new(inputs: usize, outputs: usize, weights: Vec<f32>, bias: Vec<f32>) -> Layer {
        let stride = outputs.div_ceil(LANES) * LANES;
        let mut columns = vec![0.0; inputs * stride];
        for k in 0..outputs {
            for j in 0..inputs {
                columns[j * stride + k] = f64::from(weights[k * inputs + j]);
            }
        }
        Layer {
            inputs,
            outputs,
            weights,
            bias,
            columns,
            stride,
        }
    }
}

/// A network from a device's port voltages to its port currents. See the
/// [module](self).
#[derive(Debug, Clone, PartialEq)]
pub struct MicroNet {
    /// What law it stands for (the device's own description), checked when
    /// it is given to a circuit.
    signature: String,
    ports: usize,
    /// Each input is `(v - mean) / scale` before the first layer.
    input_mean: Vec<f32>,
    input_scale: Vec<f32>,
    /// The last layer gives `y`, and the current is `scale sinh(y)`.
    output_scale: Vec<f32>,
    /// The voltages it is trained and checked in, per port.
    low: Vec<f64>,
    high: Vec<f64>,
    layers: Vec<Layer>,
}

impl MicroNet {
    /// A network from its parts. `layers` are `(inputs, outputs, weights,
    /// biases)`; the first takes `ports` inputs, the last gives `ports`.
    ///
    /// # Errors
    /// If the sizes disagree, a hidden layer is wider than [`MAX_WIDTH`],
    /// or a number is not finite.
    #[allow(clippy::type_complexity)]
    pub fn new(
        signature: String,
        ports: usize,
        input_mean: Vec<f32>,
        input_scale: Vec<f32>,
        output_scale: Vec<f32>,
        range: (Vec<f64>, Vec<f64>),
        layers: Vec<(usize, usize, Vec<f32>, Vec<f32>)>,
    ) -> Result<MicroNet, Error> {
        let (low, high) = range;
        let bad = |what: &str| Err(Error::Unsupported(format!("micro network: {what}")));
        if ports == 0 || ports > MAX_PORTS || layers.is_empty() {
            return bad("a device has one to three ports");
        }
        if input_mean.len() != ports
            || input_scale.len() != ports
            || output_scale.len() != ports
            || low.len() != ports
            || high.len() != ports
        {
            return bad("a mean, a scale or a range does not match the ports");
        }
        if !input_scale
            .iter()
            .chain(&output_scale)
            .all(|s| s.is_finite() && *s > 0.0)
            || !input_mean.iter().all(|m| m.is_finite())
            || !low
                .iter()
                .zip(&high)
                .all(|(l, h)| l.is_finite() && h.is_finite() && l < h)
        {
            return bad("a scale is zero, a range is empty or a number is not finite");
        }
        let count = layers.len();
        let mut built = Vec::with_capacity(count);
        let mut width = ports;
        for (n, (i, o, w, b)) in layers.into_iter().enumerate() {
            if i != width || w.len() != i * o || b.len() != o || o == 0 {
                return bad("a layer does not fit the one before it");
            }
            if n + 1 < count && o > MAX_WIDTH {
                return bad("a hidden layer is too wide");
            }
            if !w.iter().chain(&b).all(|x| x.is_finite()) {
                return bad("a weight is not finite");
            }
            built.push(Layer::new(i, o, w, b));
            width = o;
        }
        if width != ports {
            return bad("the last layer does not give one current per port");
        }
        Ok(MicroNet {
            signature,
            ports,
            input_mean,
            input_scale,
            output_scale,
            low,
            high,
            layers: built,
        })
    }

    /// The law it stands for.
    pub fn signature(&self) -> &str {
        &self.signature
    }

    /// Number of ports of the device.
    pub fn ports(&self) -> usize {
        self.ports
    }

    /// The box of port voltages it is trusted in: `(low, high)`.
    pub fn range(&self) -> (&[f64], &[f64]) {
        (&self.low, &self.high)
    }

    /// Multiply-adds of one evaluation with the Jacobian.
    pub fn multiply_adds(&self) -> usize {
        self.layers
            .iter()
            .map(|l| l.inputs * l.outputs * (1 + self.ports.min(l.inputs)))
            .sum()
    }

    /// Whether these port voltages are inside the box it is trusted in.
    #[inline]
    pub fn contains(&self, v: &[f64]) -> bool {
        v.iter()
            .zip(self.low.iter().zip(&self.high))
            .all(|(v, (l, h))| *v >= *l && *v <= *h)
    }

    /// How much the network is trusted at these port voltages, from 1 deep
    /// inside its box to 0 outside, and the slope of that along each port.
    /// It falls smoothly (with a continuous slope) over the last
    /// [`EDGE`] of the box on each side, so that a law handed over from
    /// the network to the analytic one there stays continuous with a
    /// continuous slope: a law that jumps at the edge of the box is one
    /// Newton can cycle on forever.
    #[inline]
    pub fn trust(&self, v: &[f64]) -> (f64, [f64; MAX_PORTS]) {
        let d = self.ports;
        let mut s = [1.0f64; MAX_PORTS];
        let mut ds = [0.0f64; MAX_PORTS];
        for c in 0..d {
            let margin = EDGE * (self.high[c] - self.low[c]);
            let (below, above) = (v[c] - self.low[c], self.high[c] - v[c]);
            let (distance, sign) = if below < above {
                (below, 1.0)
            } else {
                (above, -1.0)
            };
            if distance <= 0.0 {
                return (0.0, [0.0; MAX_PORTS]);
            }
            if distance < margin {
                let t = distance / margin;
                s[c] = t * t * (3.0 - 2.0 * t);
                ds[c] = sign * 6.0 * t * (1.0 - t) / margin;
            }
        }
        let weight: f64 = s[..d].iter().product();
        let mut slope = [0.0; MAX_PORTS];
        for c in 0..d {
            if ds[c] != 0.0 {
                slope[c] = ds[c] * (0..d).filter(|&o| o != c).map(|o| s[o]).product::<f64>();
            }
        }
        (weight, slope)
    }

    /// The currents and the Jacobian (`j[3 r + c]`, the slope of current
    /// `r` with voltage `c`, as the analytic laws give it) at these port
    /// voltages. Real-time safe.
    #[inline]
    pub fn eval(&self, v: &[f64], i: &mut [f64], j: &mut [f64; 9]) {
        let d = self.ports;
        // The activations, and their tangents along each input. Computed
        // in `f64`, like the solve around it: a law that wobbles in the
        // seventh digit leaves Newton nothing to converge on.
        let mut a = [0.0f64; MAX_WIDTH];
        let mut t = [[0.0f64; MAX_WIDTH]; MAX_PORTS];
        for c in 0..d {
            let scale = f64::from(self.input_scale[c]);
            a[c] = (v[c] - f64::from(self.input_mean[c])) / scale;
            t[c][c] = 1.0 / scale;
        }
        let last = self.layers.len() - 1;
        for (n, layer) in self.layers.iter().enumerate() {
            let stride = layer.stride;
            let mut z = [0.0f64; MAX_WIDTH];
            for (z, b) in z.iter_mut().zip(&layer.bias) {
                *z = f64::from(*b);
            }
            let mut tz = [[0.0f64; MAX_WIDTH]; MAX_PORTS];
            for q in 0..layer.inputs {
                let column = &layer.columns[q * stride..(q + 1) * stride];
                axpy(&mut z[..stride], column, a[q]);
                for c in 0..d {
                    axpy(&mut tz[c][..stride], column, t[c][q]);
                }
            }
            if n < last {
                for k in 0..stride {
                    let slope = activation_slope(z[k]);
                    a[k] = activation(z[k]);
                    for c in 0..d {
                        t[c][k] = slope * tz[c][k];
                    }
                }
            } else {
                a = z;
                t = tz;
            }
        }
        for r in 0..d {
            // scale sinh(y) and its slope, from one exponential.
            let s = 0.5 * f64::from(self.output_scale[r]);
            let e = math::exp(a[r]);
            let inverse = 1.0 / e;
            i[r] = s * (e - inverse);
            let cosh = s * (e + inverse);
            for c in 0..d {
                j[3 * r + c] = cosh * t[c][r];
            }
        }
    }

    /// The network as text, which [`MicroNet::parse`] reads back.
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        let list = |text: &mut String, name: &str, values: &mut dyn Iterator<Item = String>| {
            text.push_str(name);
            for v in values {
                let _ = write!(text, " {v}");
            }
            text.push('\n');
        };
        let _ = writeln!(text, "signature {}", self.signature);
        let _ = writeln!(text, "ports {}", self.ports);
        list(
            &mut text,
            "input_mean",
            &mut self.input_mean.iter().map(f32::to_string),
        );
        list(
            &mut text,
            "input_scale",
            &mut self.input_scale.iter().map(f32::to_string),
        );
        list(
            &mut text,
            "output_scale",
            &mut self.output_scale.iter().map(f32::to_string),
        );
        list(&mut text, "low", &mut self.low.iter().map(f64::to_string));
        list(&mut text, "high", &mut self.high.iter().map(f64::to_string));
        let _ = writeln!(text, "layers {}", self.layers.len());
        for l in &self.layers {
            let _ = writeln!(text, "layer {} {}", l.inputs, l.outputs);
            list(&mut text, "w", &mut l.weights.iter().map(f32::to_string));
            list(&mut text, "b", &mut l.bias.iter().map(f32::to_string));
        }
        text
    }

    /// Read a network written by [`MicroNet::to_text`], from its lines.
    fn parse_lines<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Result<MicroNet, Error> {
        let fail = |m: &str| Error::Unsupported(format!("micro network file: {m}"));
        let mut field = |name: &str| -> Result<String, Error> {
            let line = lines.next().ok_or_else(|| fail("ends early"))?;
            let rest = line
                .strip_prefix(name)
                .ok_or_else(|| fail(&format!("expected `{name}`")))?;
            Ok(rest.trim().to_string())
        };
        let signature = field("signature")?;
        let count = |s: String| {
            s.parse::<usize>()
                .map_err(|_| fail("a count is not a number"))
        };
        let ports = count(field("ports")?)?;
        let f32s = |s: String| -> Result<Vec<f32>, Error> {
            s.split_whitespace()
                .map(|w| w.parse().map_err(|_| fail("a value is not a number")))
                .collect()
        };
        let f64s = |s: String| -> Result<Vec<f64>, Error> {
            s.split_whitespace()
                .map(|w| w.parse().map_err(|_| fail("a value is not a number")))
                .collect()
        };
        let input_mean = f32s(field("input_mean")?)?;
        let input_scale = f32s(field("input_scale")?)?;
        let output_scale = f32s(field("output_scale")?)?;
        let low = f64s(field("low")?)?;
        let high = f64s(field("high")?)?;
        let n = count(field("layers")?)?;
        let mut layers = Vec::with_capacity(n);
        for _ in 0..n {
            let size = field("layer")?;
            let mut it = size.split_whitespace();
            let (i, o) = match (it.next(), it.next()) {
                (Some(i), Some(o)) => (
                    i.parse().map_err(|_| fail("a size is not a number"))?,
                    o.parse().map_err(|_| fail("a size is not a number"))?,
                ),
                _ => return Err(fail("a layer needs its inputs and outputs")),
            };
            let w = f32s(field("w")?)?;
            let b = f32s(field("b")?)?;
            layers.push((i, o, w, b));
        }
        MicroNet::new(
            signature,
            ports,
            input_mean,
            input_scale,
            output_scale,
            (low, high),
            layers,
        )
    }

    /// Read one network written by [`MicroNet::to_text`].
    ///
    /// # Errors
    /// If the text is not such a file.
    pub fn parse(text: &str) -> Result<MicroNet, Error> {
        MicroNet::parse_lines(&mut text.lines().filter(|l| !l.trim().is_empty()))
    }

    /// Read the networks of a set written by [`write_set`].
    ///
    /// # Errors
    /// If the text is not such a file.
    pub fn parse_set(text: &str) -> Result<Vec<MicroNet>, Error> {
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        let fail = |m: &str| Error::Unsupported(format!("micro network file: {m}"));
        if lines.next().map(str::trim) != Some("robine-spice micro 1") {
            return Err(fail("not a robine-spice micro network set, version 1"));
        }
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("nets "))
            .and_then(|n| n.trim().parse().ok())
            .ok_or_else(|| fail("expected `nets <count>`"))?;
        (0..count)
            .map(|_| MicroNet::parse_lines(&mut lines))
            .collect()
    }
}

/// Several networks as one text, which [`MicroNet::parse_set`] reads back.
pub fn write_set(nets: &[MicroNet]) -> String {
    let mut text = format!("robine-spice micro 1\nnets {}\n", nets.len());
    for net in nets {
        text.push_str(&net.to_text());
    }
    text
}

/// The rational stand-in for tanh the networks are trained with (see
/// [`crate::activation`]), in `f64`.
#[inline]
fn activation(x: f64) -> f64 {
    let a = x.clamp(-3.0, 3.0);
    let a2 = a * a;
    a * (27.0 + a2) / (27.0 + 9.0 * a2)
}

/// Its slope.
#[inline]
fn activation_slope(x: f64) -> f64 {
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let x2 = x * x;
    let d = 27.0 + 9.0 * x2;
    ((27.0 + 3.0 * x2) * d - 18.0 * x2 * (27.0 + x2)) / (d * d)
}

/// `z += column * x`, on vectors of [`LANES`].
#[inline(always)]
fn axpy(z: &mut [f64], column: &[f64], x: f64) {
    let (z, _) = z.as_chunks_mut::<LANES>();
    let (column, _) = column.as_chunks::<LANES>();
    for (z, w) in z.iter_mut().zip(column) {
        for lane in 0..LANES {
            z[lane] = w[lane].fused(x, z[lane]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net() -> MicroNet {
        MicroNet::new(
            "test".into(),
            2,
            vec![0.5, 100.0],
            vec![1.0, 50.0],
            vec![1e-3, 1e-6],
            (vec![-3.0, 0.0], vec![3.0, 400.0]),
            vec![
                (
                    2,
                    4,
                    vec![0.4, -0.2, 0.1, 0.3, -0.5, 0.2, 0.7, 0.1],
                    vec![0.1, 0.0, -0.1, 0.05],
                ),
                (
                    4,
                    2,
                    vec![0.3, -0.6, 0.2, 0.1, -0.4, 0.5, 0.2, 0.3],
                    vec![0.0, 0.1],
                ),
            ],
        )
        .unwrap()
    }

    #[test]
    fn its_trust_falls_smoothly_to_the_edge_of_its_box() {
        let n = net(); // box [-3, 3] x [0, 400]
        assert_eq!(n.trust(&[0.0, 200.0]).0, 1.0);
        assert_eq!(n.trust(&[3.5, 200.0]).0, 0.0);
        assert_eq!(n.trust(&[0.0, -1.0]).0, 0.0);
        // Across the edge band the weight is continuous and its slope is
        // its derivative.
        for v in [[-2.9, 200.0], [2.75, 390.0], [-2.5, 10.0], [0.0, 395.0]] {
            let (w, slope) = n.trust(&v);
            assert!(w > 0.0 && w < 1.0, "{v:?} is in the band: {w}");
            for c in 0..2 {
                let h = [1e-6, 1e-4][c];
                let (mut up, mut down) = (v, v);
                up[c] += h;
                down[c] -= h;
                let numeric = (n.trust(&up).0 - n.trust(&down).0) / (2.0 * h);
                assert!(
                    (numeric - slope[c]).abs() <= 1e-6 * numeric.abs().max(1e-3),
                    "{v:?} port {c}: {numeric} against {}",
                    slope[c]
                );
            }
        }
        // Sliding out of the box, the weight reaches 0 with no jump.
        let near = n.trust(&[3.0 - 1e-9, 200.0]).0;
        assert!(near < 1e-15, "{near}");
    }

    #[test]
    fn its_jacobian_is_the_derivative_of_its_currents() {
        let n = net();
        let at = [0.7, 180.0];
        let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
        n.eval(&at, &mut i, &mut j);
        for c in 0..2 {
            let h = [1e-3, 1e-1][c];
            let (mut up, mut down) = ([0.0; 2], [0.0; 2]);
            let mut scratch = [0.0; 9];
            let (mut a, mut b) = (at, at);
            a[c] += h;
            b[c] -= h;
            n.eval(&a, &mut up, &mut scratch);
            n.eval(&b, &mut down, &mut scratch);
            for r in 0..2 {
                let numeric = (up[r] - down[r]) / (2.0 * h);
                let tolerance = 2e-3 * numeric.abs() + 1e-12;
                assert!(
                    (numeric - j[3 * r + c]).abs() < tolerance,
                    "d i{r} / d v{c}: {numeric} against {}",
                    j[3 * r + c]
                );
            }
        }
    }

    #[test]
    fn it_reads_back_what_it_wrote() {
        let n = net();
        assert_eq!(MicroNet::parse(&n.to_text()).unwrap(), n);
        let set = write_set(&[n.clone(), n.clone()]);
        assert_eq!(MicroNet::parse_set(&set).unwrap(), vec![n.clone(), n]);
    }

    #[test]
    fn it_knows_the_box_it_is_trusted_in() {
        let n = net();
        assert!(n.contains(&[0.0, 200.0]));
        assert!(!n.contains(&[3.5, 200.0]));
        assert!(!n.contains(&[0.0, -1.0]));
    }

    #[test]
    #[ignore = "timed in a release build"]
    fn timing_of_a_triode_sized_network() {
        for hidden in [8usize, 16] {
            let w1 = vec![0.1f32; 2 * hidden];
            let w2 = vec![0.05f32; hidden * hidden];
            let w3 = vec![0.05f32; hidden * 2];
            let n = MicroNet::new(
                "t".into(),
                2,
                vec![0.0; 2],
                vec![1.0; 2],
                vec![1e-3; 2],
                (vec![-10.0, 0.0], vec![10.0, 400.0]),
                vec![
                    (2, hidden, w1, vec![0.0; hidden]),
                    (hidden, hidden, w2, vec![0.0; hidden]),
                    (hidden, 2, w3, vec![0.0; 2]),
                ],
            )
            .unwrap();
            let (mut i, mut j) = ([0.0; 2], [0.0; 9]);
            let count = 2_000_000;
            let began = std::time::Instant::now();
            let mut sink = 0.0;
            for k in 0..count {
                let v = [
                    -1.5 + 0.3 * ((k % 97) as f64 / 97.0),
                    250.0 + 20.0 * ((k % 89) as f64 / 89.0),
                ];
                n.eval(&v, &mut i, &mut j);
                sink += i[0] + j[4];
            }
            std::hint::black_box(sink);
            println!(
                "2-{hidden}-{hidden}-2: {:.1} ns",
                began.elapsed().as_secs_f64() * 1e9 / count as f64
            );
        }
    }

    #[test]
    fn it_refuses_what_does_not_fit_together() {
        assert!(MicroNet::parse("nonsense").is_err());
        let wide = MicroNet::new(
            "x".into(),
            1,
            vec![0.0],
            vec![1.0],
            vec![1.0],
            (vec![-1.0], vec![1.0]),
            vec![
                (1, 40, vec![0.0; 40], vec![0.0; 40]),
                (40, 1, vec![0.0; 40], vec![0.0; 1]),
            ],
        );
        assert!(wide.is_err());
    }
}
