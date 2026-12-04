//! A small network that stands in for the nonlinear solve.
//!
//! Every sample, the circuit is reduced to `v = p + K i(v)` on its
//! nonlinear ports: `p` is what the linear network drives the ports to
//! (the port voltages with no port current), `K` how the port currents
//! come back on the ports, and Newton finds the currents `i` that agree
//! with the devices. `p` is known before anything is solved and `K` is set
//! by the controls, so the currents are a function of `p` and of the
//! positions of the controls that move `K`: that function is what a
//! [`Surrogate`] learns, and evaluating it costs a fixed, small number of
//! multiply-adds where Newton takes a few factorisations of `K`.
//!
//! The network is a plain multilayer perceptron with an activation that is
//! a rational function (no `tanh` on the audio path), trained off line (the
//! trainer is `spice-lab nn` in robine-wavelab) and read from a text file by
//! [`Surrogate::parse`]. Nothing here allocates once the network is built.

use crate::fused::Fused;
use crate::Error;
use std::fmt::Write as _;

/// How many inputs a row is read at a time: rows are padded to a multiple
/// of this so the dot products run on whole vectors.
const LANES: usize = 8;

/// The activation: `tanh`'s rational approximation `x (27 + x²) / (27 +
/// 9 x²)`, held at ±1 beyond ±3, where it reaches it with a zero slope.
/// The trainer uses this same function, so that nothing is approximated at
/// run time that was not so when the network learnt.
#[inline]
pub fn activation(x: f32) -> f32 {
    let a = x.clamp(-3.0, 3.0);
    let a2 = a * a;
    a * (27.0 + a2) / (27.0 + 9.0 * a2)
}

/// The slope of [`activation`].
#[inline]
pub fn activation_slope(x: f32) -> f32 {
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let x2 = x * x;
    let d = 27.0 + 9.0 * x2;
    ((27.0 + 3.0 * x2) * d - 18.0 * x2 * (27.0 + x2)) / (d * d)
}

/// One dense layer: `outputs` rows of `inputs` weights, each padded with
/// zeros up to a multiple of [`LANES`].
#[derive(Debug, Clone, PartialEq)]
struct Layer {
    inputs: usize,
    outputs: usize,
    /// Row stride: `inputs` rounded up to a multiple of [`LANES`].
    stride: usize,
    weights: Vec<f32>,
    bias: Vec<f32>,
}

impl Layer {
    fn new(inputs: usize, outputs: usize, weights: &[f32], bias: &[f32]) -> Result<Layer, Error> {
        if inputs == 0 || outputs == 0 || weights.len() != inputs * outputs || bias.len() != outputs
        {
            return Err(Error::Unsupported(format!(
                "a surrogate layer of {inputs} inputs and {outputs} outputs needs {} weights and \
                 {outputs} biases, got {} and {}",
                inputs * outputs,
                weights.len(),
                bias.len()
            )));
        }
        let stride = inputs.div_ceil(LANES) * LANES;
        let mut padded = vec![0.0; stride * outputs];
        for (row, w) in padded
            .chunks_exact_mut(stride)
            .zip(weights.chunks_exact(inputs))
        {
            row[..inputs].copy_from_slice(w);
        }
        Ok(Layer {
            inputs,
            outputs,
            stride,
            weights: padded,
            bias: bias.to_vec(),
        })
    }

    /// `out = W input + bias`, `input` being `stride` long (zero past
    /// `inputs`).
    #[inline]
    fn apply(&self, input: &[f32], out: &mut [f32]) {
        let input = &input[..self.stride];
        for ((o, row), bias) in out
            .iter_mut()
            .zip(self.weights.chunks_exact(self.stride))
            .zip(&self.bias)
        {
            let mut acc = [0.0f32; LANES];
            let (rows, _) = row.as_chunks::<LANES>();
            let (xs, _) = input.as_chunks::<LANES>();
            for (w, x) in rows.iter().zip(xs) {
                for lane in 0..LANES {
                    acc[lane] = w[lane].fused(x[lane], acc[lane]);
                }
            }
            let half = [
                acc[0] + acc[4],
                acc[1] + acc[5],
                acc[2] + acc[6],
                acc[3] + acc[7],
            ];
            *o = bias + ((half[0] + half[2]) + (half[1] + half[3]));
        }
    }
}

/// A network from the drive of the nonlinear ports and the positions of
/// some controls to the current through each port. See the
/// [module](self) for what it stands in for.
#[derive(Debug, Clone, PartialEq)]
pub struct Surrogate {
    ports: usize,
    controls: Vec<String>,
    /// Whether the previous sample's solved port voltages are inputs too,
    /// after the controls: the previous solution is already an excellent
    /// start on most samples (the signal moves little in one), so a
    /// network given it has only the jump between two samples to learn,
    /// not the whole map. One trained without it made Newton slower.
    previous: bool,
    /// Whether the outputs are the jumps of the port voltages from the
    /// previous solution, in volts, instead of the port currents: the
    /// natural target for a network that starts Newton. A current error is
    /// amplified by `K` (tens of kilohms a row) before it becomes the
    /// starting voltages, where a volt of jump error is a volt.
    jumps: bool,
    /// Each input is `(x - mean) / scale` before the first layer; the
    /// drive of the ports first, then the controls, then the previous
    /// solution when [`previous`](Self::previous).
    input_mean: Vec<f32>,
    input_scale: Vec<f32>,
    /// The last layer gives `y`, and the current is `scale sinh(y)`: a
    /// diode's current covers twenty decades and the network is asked for
    /// its logarithm.
    output_scale: Vec<f32>,
    layers: Vec<Layer>,
    // Scratch, two buffers as wide as the widest layer.
    a: Vec<f32>,
    b: Vec<f32>,
}

impl Surrogate {
    /// A network from its parts. `layers` are `(inputs, outputs, weights,
    /// biases)`, weights row by row (one row per output). The first layer
    /// takes `ports + controls.len()` inputs and the last gives `ports`
    /// outputs.
    ///
    /// # Errors
    /// If the sizes disagree, or a scale is zero or not finite.
    #[allow(clippy::type_complexity)]
    pub fn new(
        ports: usize,
        controls: Vec<String>,
        previous: bool,
        jumps: bool,
        input_mean: Vec<f32>,
        input_scale: Vec<f32>,
        output_scale: Vec<f32>,
        layers: Vec<(usize, usize, Vec<f32>, Vec<f32>)>,
    ) -> Result<Surrogate, Error> {
        let inputs = ports + controls.len() + if previous { ports } else { 0 };
        let bad = |what: &str| Err(Error::Unsupported(format!("surrogate: {what}")));
        if ports == 0 || layers.is_empty() {
            return bad("no ports or no layers");
        }
        if input_mean.len() != inputs || input_scale.len() != inputs || output_scale.len() != ports
        {
            return bad("a mean or a scale does not match the ports and controls");
        }
        if !input_scale
            .iter()
            .chain(&output_scale)
            .all(|s| s.is_finite() && *s > 0.0)
            || !input_mean.iter().all(|m| m.is_finite())
        {
            return bad("a scale is zero or a number is not finite");
        }
        let mut built = Vec::with_capacity(layers.len());
        let mut width = inputs;
        for (i, o, w, b) in &layers {
            if *i != width {
                return bad("a layer does not take what the one before gives");
            }
            if !w.iter().chain(b).all(|x| x.is_finite()) {
                return bad("a weight is not finite");
            }
            built.push(Layer::new(*i, *o, w, b)?);
            width = *o;
        }
        if width != ports {
            return bad("the last layer does not give one current per port");
        }
        let widest = built
            .iter()
            .map(|l| l.stride.max(l.outputs.div_ceil(LANES) * LANES))
            .max()
            .unwrap_or(LANES)
            .max(inputs.div_ceil(LANES) * LANES);
        if jumps && !previous {
            return bad("jumps need the previous solution to jump from");
        }
        Ok(Surrogate {
            ports,
            controls,
            previous,
            jumps,
            input_mean,
            input_scale,
            output_scale,
            layers: built,
            a: vec![0.0; widest],
            b: vec![0.0; widest],
        })
    }

    /// Number of nonlinear ports it answers for.
    pub fn ports(&self) -> usize {
        self.ports
    }

    /// The controls it takes as inputs, by name, in order.
    pub fn controls(&self) -> &[String] {
        &self.controls
    }

    /// Whether it reads the previous sample's solution too.
    pub fn previous(&self) -> bool {
        self.previous
    }

    /// Whether it gives the jumps of the port voltages instead of the
    /// port currents.
    pub fn jumps(&self) -> bool {
        self.jumps
    }

    /// The currents through the ports for this drive and these positions
    /// (0 to 1) of [`controls`](Surrogate::controls) - or, for a network
    /// of [`jumps`](Surrogate::jumps), the jumps of the port voltages from
    /// `previous`, in volts. Real-time safe.
    ///
    /// # Panics
    /// If a slice is not the length it should be.
    pub fn evaluate(
        &mut self,
        drive: &[f64],
        positions: &[f64],
        previous: &[f64],
        currents: &mut [f64],
    ) {
        assert_eq!(drive.len(), self.ports);
        assert_eq!(positions.len(), self.controls.len());
        assert_eq!(currents.len(), self.ports);
        let before = if self.previous {
            assert_eq!(previous.len(), self.ports);
            previous
        } else {
            &[]
        };
        let inputs = self.ports + self.controls.len() + before.len();
        let first = self.layers[0].stride;
        for (k, x) in drive.iter().chain(positions).chain(before).enumerate() {
            self.a[k] = (*x as f32 - self.input_mean[k]) / self.input_scale[k];
        }
        self.a[inputs..first].fill(0.0);
        let last = self.layers.len() - 1;
        for (n, layer) in self.layers.iter().enumerate() {
            let (input, out) = (&self.a, &mut self.b);
            layer.apply(input, &mut out[..layer.outputs]);
            if n < last {
                for y in &mut out[..layer.outputs] {
                    *y = activation(*y);
                }
                // The next layer reads a padded row.
                let next = self.layers[n + 1].stride;
                out[layer.outputs..next].fill(0.0);
            }
            std::mem::swap(&mut self.a, &mut self.b);
        }
        for ((c, y), s) in currents.iter_mut().zip(&self.a).zip(&self.output_scale) {
            // A current covers decades and is asked as a logarithm; a jump
            // of volts is volts.
            *c = f64::from(if self.jumps { s * y } else { s * y.sinh() });
        }
    }

    /// The network as text, which [`parse`](Surrogate::parse) reads back.
    pub fn to_text(&self) -> String {
        let mut text = String::from("robine-spice surrogate 1\n");
        let list = |text: &mut String, name: &str, values: &[f32]| {
            text.push_str(name);
            for v in values {
                let _ = write!(text, " {v}");
            }
            text.push('\n');
        };
        let _ = writeln!(text, "ports {}", self.ports);
        let _ = writeln!(text, "controls {}", self.controls.join(" "));
        if self.previous {
            let _ = writeln!(text, "previous 1");
        }
        if self.jumps {
            let _ = writeln!(text, "jumps 1");
        }
        list(&mut text, "input_mean", &self.input_mean);
        list(&mut text, "input_scale", &self.input_scale);
        list(&mut text, "output_scale", &self.output_scale);
        let _ = writeln!(text, "layers {}", self.layers.len());
        for layer in &self.layers {
            let _ = writeln!(text, "layer {} {}", layer.inputs, layer.outputs);
            let rows: Vec<f32> = layer
                .weights
                .chunks_exact(layer.stride)
                .flat_map(|r| r[..layer.inputs].iter().copied())
                .collect();
            list(&mut text, "w", &rows);
            list(&mut text, "b", &layer.bias);
        }
        text
    }

    /// Read a network written by [`to_text`](Surrogate::to_text).
    ///
    /// # Errors
    /// If the text is not such a file, or the network it describes is not
    /// consistent.
    pub fn parse(text: &str) -> Result<Surrogate, Error> {
        let fail = |m: &str| Error::Unsupported(format!("surrogate file: {m}"));
        let mut lines = text.lines().filter(|l| !l.trim().is_empty()).peekable();
        if lines.next().map(str::trim) != Some("robine-spice surrogate 1") {
            return Err(fail("not a robine-spice surrogate, version 1"));
        }
        fn field<'a>(
            lines: &mut impl Iterator<Item = &'a str>,
            name: &str,
        ) -> Result<Vec<&'a str>, Error> {
            let fail = |m: &str| Error::Unsupported(format!("surrogate file: {m}"));
            let line = lines.next().ok_or_else(|| fail("ends early"))?;
            let mut words = line.split_whitespace();
            if words.next() != Some(name) {
                return Err(fail(&format!("expected `{name}`")));
            }
            Ok(words.collect())
        }
        let number = |words: &[&str]| -> Result<usize, Error> {
            words
                .first()
                .and_then(|w| w.parse().ok())
                .ok_or_else(|| fail("a count is not a number"))
        };
        let floats = |words: Vec<&str>| -> Result<Vec<f32>, Error> {
            words
                .iter()
                .map(|w| w.parse().map_err(|_| fail("a value is not a number")))
                .collect()
        };
        let ports = number(&field(&mut lines, "ports")?)?;
        let controls: Vec<String> = field(&mut lines, "controls")?
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let previous = if lines
            .peek()
            .is_some_and(|l| l.split_whitespace().next() == Some("previous"))
        {
            number(&field(&mut lines, "previous")?)? != 0
        } else {
            false
        };
        let jumps = if lines
            .peek()
            .is_some_and(|l| l.split_whitespace().next() == Some("jumps"))
        {
            number(&field(&mut lines, "jumps")?)? != 0
        } else {
            false
        };
        let input_mean = floats(field(&mut lines, "input_mean")?)?;
        let input_scale = floats(field(&mut lines, "input_scale")?)?;
        let output_scale = floats(field(&mut lines, "output_scale")?)?;
        let count = number(&field(&mut lines, "layers")?)?;
        let mut layers = Vec::with_capacity(count);
        for _ in 0..count {
            let size = field(&mut lines, "layer")?;
            let (i, o) = match size.as_slice() {
                [i, o] => (
                    i.parse().map_err(|_| fail("a size is not a number"))?,
                    o.parse().map_err(|_| fail("a size is not a number"))?,
                ),
                _ => return Err(fail("a layer needs its inputs and outputs")),
            };
            let w = floats(field(&mut lines, "w")?)?;
            let b = floats(field(&mut lines, "b")?)?;
            layers.push((i, o, w, b));
        }
        Surrogate::new(
            ports,
            controls,
            previous,
            jumps,
            input_mean,
            input_scale,
            output_scale,
            layers,
        )
    }

    /// Multiply-adds per evaluation, for cost estimates.
    pub fn multiply_adds(&self) -> usize {
        self.layers.iter().map(|l| l.inputs * l.outputs).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Surrogate {
        // Two ports, one control; one hidden layer of three.
        Surrogate::new(
            2,
            vec!["Gain".into()],
            false,
            false,
            vec![0.0, 1.0, 0.5],
            vec![1.0, 2.0, 0.5],
            vec![1e-3, 1e-6],
            vec![
                (
                    3,
                    3,
                    vec![0.5, -0.2, 0.1, 0.3, 0.8, -0.4, -0.6, 0.2, 0.9],
                    vec![0.1, 0.0, -0.1],
                ),
                (3, 2, vec![0.7, -0.5, 0.2, 0.1, 0.4, -0.3], vec![0.0, 0.05]),
            ],
        )
        .unwrap()
    }

    #[test]
    fn the_activation_is_continuous_and_its_slope_is_its_slope() {
        for x in [
            -4.0f32, -3.0, -2.9, -1.0, -0.1, 0.0, 0.3, 2.0, 2.99, 3.0, 5.0,
        ] {
            let h = 1e-3f32;
            let numeric = (activation(x + h) - activation(x - h)) / (2.0 * h);
            assert!(
                (numeric - activation_slope(x)).abs() < 5e-3,
                "{x}: {numeric} {}",
                activation_slope(x)
            );
        }
        assert!((activation(3.0) - 1.0).abs() < 1e-6);
        assert!((activation(0.5) - 0.5f32.tanh()).abs() < 0.02);
    }

    #[test]
    fn it_reads_back_what_it_wrote() {
        let mut a = tiny();
        let mut b = Surrogate::parse(&a.to_text()).unwrap();
        assert_eq!(a, b);
        let (mut x, mut y) = ([0.0; 2], [0.0; 2]);
        a.evaluate(&[0.3, -1.2], &[0.7], &[], &mut x);
        b.evaluate(&[0.3, -1.2], &[0.7], &[], &mut y);
        assert_eq!(x, y);
    }

    #[test]
    fn it_gives_the_arithmetic_of_its_layers() {
        let mut s = tiny();
        let mut out = [0.0; 2];
        s.evaluate(&[0.3, -1.2], &[0.7], &[], &mut out);
        // By hand, in f64.
        let x = [0.3f64, (-1.2 - 1.0) / 2.0, (0.7 - 0.5) / 0.5];
        let act = |v: f64| f64::from(activation(v as f32));
        let h = [
            act(0.5 * x[0] - 0.2 * x[1] + 0.1 * x[2] + 0.1),
            act(0.3 * x[0] + 0.8 * x[1] - 0.4 * x[2]),
            act(-0.6 * x[0] + 0.2 * x[1] + 0.9 * x[2] - 0.1),
        ];
        let y = [
            0.7 * h[0] - 0.5 * h[1] + 0.2 * h[2],
            0.1 * h[0] + 0.4 * h[1] - 0.3 * h[2] + 0.05,
        ];
        let want = [1e-3 * y[0].sinh(), 1e-6 * y[1].sinh()];
        for (o, w) in out.iter().zip(want) {
            assert!((o - w).abs() <= 1e-6 * w.abs() + 1e-12, "{o} {w}");
        }
    }

    #[test]
    fn it_refuses_a_network_that_does_not_fit_together() {
        let net = |inner: usize| {
            Surrogate::new(
                2,
                vec![],
                false,
                false,
                vec![0.0; 2],
                vec![1.0; 2],
                vec![1.0; 2],
                vec![
                    (2, inner, vec![0.0; 2 * inner], vec![0.0; inner]),
                    (3, 2, vec![0.0; 6], vec![0.0; 2]),
                ],
            )
        };
        assert!(net(3).is_ok());
        assert!(net(4).is_err());
        assert!(Surrogate::parse("hello").is_err());
    }
}
