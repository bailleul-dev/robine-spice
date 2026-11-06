//! SPICE netlist reader: text in, a flat list of primitive elements out.
//!
//! Subcircuits are expanded here, so the rest of the crate only ever sees
//! primitives connected to numbered nodes (node 0 is ground).

use crate::device::{
    BjtModel, Depletion, DiodeModel, JfetModel, MosfetModel, PentodeModel, TriodeModel,
};
use crate::error::Error;
use std::collections::HashMap;

pub(crate) const GROUND: usize = 0;

/// How a potentiometer's wiper position maps to the resistance split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taper {
    /// Resistance proportional to the position ("B" pots).
    Linear,
    /// Slow start, fast finish ("A" / audio pots): 10 % of the track at
    /// half rotation.
    Log,
    /// Fast start, slow finish ("C" pots): the mirror of `Log`, 90 % at half.
    AntiLog,
}

/// Share of the track of an "A" (audio) potentiometer at half rotation.
///
/// CTS, Series 450G guitar potentiometer datasheet ("CTS Guitar Series 24mm
/// Potentiometer Series 450G"), taper table, "% Resistance @ 50% Rotation":
/// audio taper code A = 10 % (the others are C 5 %, B 15 %, BD 20 %,
/// H 25 %, J 30 %; linear 50 %), at
/// <https://www.mouser.com/datasheet/2/96/450g-786248.pdf>.
pub(crate) const AUDIO_AT_HALF: f64 = 0.10;

impl Taper {
    /// Fraction of the total resistance between the low end and the wiper
    /// for a position (the rotation) in `0..=1`.
    ///
    /// The position is kept away from the end stops (0.001 and 0.999) so
    /// that neither half of the track ever becomes a dead short.
    ///
    /// `Log` is the audio law of a datasheet, not an ideal logarithm: the
    /// datasheet gives one point, the share of the track at 50 % rotation
    /// (10 %, `AUDIO_AT_HALF`), and a carbon audio track is two regions of
    /// constant resistivity that meet at about 50 % of the rotation
    /// (<https://en.wikipedia.org/wiki/Potentiometer>, "Logarithmic
    /// potentiometer"), so the law is two straight lines through that
    /// point: 0 to 10 % over the first half of the rotation, 10 to 100 %
    /// over the second. (It
    /// was LiveSPICE's `(e^(2x) - 1) / (e^2 - 1)`, 27 % at half: no
    /// datasheet's "A".) `AntiLog` is its mirror.
    pub fn fraction(self, position: f64) -> f64 {
        let x = position.clamp(1e-3, 1.0 - 1e-3);
        let audio = |x: f64| {
            if x <= 0.5 {
                2.0 * AUDIO_AT_HALF * x
            } else {
                AUDIO_AT_HALF + 2.0 * (1.0 - AUDIO_AT_HALF) * (x - 0.5)
            }
        };
        match self {
            Taper::Linear => x,
            Taper::Log => audio(x),
            Taper::AntiLog => 1.0 - audio(1.0 - x),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Taper::Linear => "lin",
            Taper::Log => "log",
            Taper::AntiLog => "antilog",
        }
    }
}

/// What a periodic source does over one period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    /// `offset + amplitude sin(2 pi (f t + phase))`, `phase` in turns.
    Sine {
        offset: f64,
        amplitude: f64,
        phase: f64,
    },
    /// From `low` up to `high` in `rise`, there for `width`, back down in
    /// `fall`, all three as fractions of the period, and `low` until the
    /// next period.
    Pulse {
        low: f64,
        high: f64,
        rise: f64,
        width: f64,
        fall: f64,
    },
}

impl Shape {
    /// Value `phase` of the way through a period, `phase` in `0..1`.
    #[inline]
    pub(crate) fn at(&self, phase: f64) -> f64 {
        match *self {
            Shape::Sine {
                offset,
                amplitude,
                phase: start,
            } => offset + amplitude * (std::f64::consts::TAU * (phase + start)).sin(),
            Shape::Pulse {
                low,
                high,
                rise,
                width,
                fall,
            } => {
                if phase < rise {
                    low + (high - low) * phase / rise
                } else if phase < rise + width {
                    high
                } else if phase < rise + width + fall {
                    high - (high - low) * (phase - rise - width) / fall
                } else {
                    low
                }
            }
        }
    }

    /// Value before time starts, the one the operating point is found
    /// with. A pulse that rises at once is still low then, as in SPICE.
    pub(crate) fn at_rest(&self) -> f64 {
        match *self {
            Shape::Sine { .. } => self.at(0.0),
            Shape::Pulse { low, .. } => low,
        }
    }
}

/// A source that repeats: an oscillator given, not built from components.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wave {
    pub shape: Shape,
    pub hertz: f64,
    /// With a range, the frequency is a control running from the first
    /// value to the second as `pos` goes from 0 to 1.
    pub range: Option<(f64, f64)>,
    pub pos: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kind {
    /// Nodes `[a, b]`.
    Resistor { r: f64 },
    /// Nodes `[a, b]`.
    Capacitor { c: f64 },
    /// Nodes `[a, b]`.
    Inductor { l: f64 },
    /// Nodes `[plus, minus]`. With a `wave`, the source follows it and `dc`
    /// is not used.
    VSource { dc: f64, wave: Option<Wave> },
    /// Nodes `[plus, minus]`; the current flows from plus to minus through
    /// the source.
    ISource { dc: f64, wave: Option<Wave> },
    /// Nodes `[plus, minus, control plus, control minus]`.
    Vccs { g: f64 },
    /// Nodes `[plus, minus, control plus, control minus]`.
    Vcvs { gain: f64 },
    /// Nodes `[anode, cathode]`.
    Diode(DiodeModel),
    /// Nodes `[collector, base, emitter]`.
    Bjt(BjtModel),
    /// Nodes `[drain, gate, source]`.
    Jfet(JfetModel),
    /// Nodes `[drain, gate, source, bulk]`.
    Mosfet(MosfetModel),
    /// Nodes `[plate, grid, cathode]`.
    Triode(TriodeModel),
    /// Nodes `[plate, grid, screen, cathode]`.
    Pentode(PentodeModel),
    /// Nodes `[plus, minus]`; `control` is the index of the voltage source
    /// whose current is copied, `gain` times, from plus to minus.
    Cccs { gain: f64, control: usize },
    /// Nodes `[high, wiper, low]`.
    Pot { r: f64, taper: Taper, pos: f64 },
    /// Nodes `[plus, minus, control plus, control minus]`: a voltage
    /// source that repeats the control voltage `seconds` later. With a
    /// `range`, the delay is a control instead, running from the first
    /// value to the second as `pos` goes from 0 to 1. If `swept`, a fifth
    /// node follows whose voltage moves the delay within its range, one
    /// volt for the whole of it.
    Delay {
        seconds: f64,
        range: Option<(f64, f64)>,
        pos: f64,
        swept: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Element {
    /// Controls that move together share a gang name, which is then the
    /// name of the one control they form.
    pub gang: Option<String>,
    pub name: String,
    pub nodes: Vec<usize>,
    pub kind: Kind,
}

#[derive(Debug, Clone)]
pub(crate) struct Netlist {
    pub title: String,
    /// Node names; index 0 is ground.
    pub nodes: Vec<String>,
    pub elements: Vec<Element>,
    /// Index in `elements` of the voltage source driven by the audio input.
    pub input: usize,
    /// The output is the voltage of the first node relative to the second.
    pub output: (usize, usize),
    pub warnings: Vec<String>,
}

/// Resistances of the two halves of a potentiometer track, `(low to wiper,
/// high to wiper)`.
pub(crate) fn pot_halves(r: f64, taper: Taper, pos: f64) -> (f64, f64) {
    let f = taper.fraction(pos);
    (r * f, r * (1.0 - f))
}

/// Delay time of a delay element for a control position: geometric between
/// the two ends of its range, as the ear hears time ratios.
pub(crate) fn delay_seconds(seconds: f64, range: Option<(f64, f64)>, pos: f64) -> f64 {
    match range {
        Some((min, max)) => min * (max / min).powf(pos.clamp(0.0, 1.0)),
        None => seconds,
    }
}

/// Frequency of a periodic source for a control position: geometric
/// between the two ends of its range.
pub(crate) fn wave_hertz(hertz: f64, range: Option<(f64, f64)>, pos: f64) -> f64 {
    match range {
        Some((min, max)) => min * (max / min).powf(pos.clamp(0.0, 1.0)),
        None => hertz,
    }
}

/// Parse a SPICE number: a float followed by an optional scale suffix and
/// optional unit letters (`4.7k`, `100n`, `1Meg`, `10uF`, `1e-12`).
pub(crate) fn parse_value(token: &str) -> Option<f64> {
    let t = token.trim();
    let bytes = t.as_bytes();
    let mut end = 0;
    let mut seen_digit = false;
    while end < bytes.len() {
        let c = bytes[end];
        let ok = match c {
            b'0'..=b'9' => {
                seen_digit = true;
                true
            }
            b'.' => true,
            b'+' | b'-' => end == 0 || matches!(bytes[end - 1], b'e' | b'E'),
            // An exponent only if digits (or a sign then digits) follow.
            b'e' | b'E' => {
                seen_digit
                    && match bytes.get(end + 1) {
                        Some(b'0'..=b'9') => true,
                        Some(b'+' | b'-') => matches!(bytes.get(end + 2), Some(b'0'..=b'9')),
                        _ => false,
                    }
            }
            _ => false,
        };
        if !ok {
            break;
        }
        end += 1;
    }
    if !seen_digit {
        return None;
    }
    let digits = &t[..end];
    let suffix = t[end..].to_ascii_lowercase();
    // "µ" and "μ" are both in the wild.
    let suffix = suffix.replace(['µ', 'μ'], "u");
    let exponent = if suffix.starts_with("meg") {
        Some(6)
    } else if suffix.starts_with("mil") {
        None
    } else {
        match suffix.chars().next() {
            None => Some(0),
            Some('t') => Some(12),
            Some('g') => Some(9),
            Some('k') => Some(3),
            Some('m') => Some(-3),
            Some('u') => Some(-6),
            Some('n') => Some(-9),
            Some('p') => Some(-12),
            Some('f') => Some(-15),
            // Bare unit letters ("10V", "5A", "1Ohm").
            Some(c) if c.is_ascii_alphabetic() => Some(0),
            Some(_) => return None,
        }
    };
    // Let the decimal parser apply the scale, so that `200n` is exactly the
    // float nearest to 200e-9 rather than a product rounded twice.
    let v: f64 = match exponent {
        Some(e) if !digits.contains(['e', 'E']) => format!("{digits}e{e}").parse().ok()?,
        Some(e) => digits.parse::<f64>().ok()? * 10f64.powi(e),
        None => digits.parse::<f64>().ok()? * 25.4e-6,
    };
    v.is_finite().then_some(v)
}

#[derive(Clone)]
struct Line {
    no: usize,
    tokens: Vec<String>,
}

fn err<T>(line: usize, message: impl Into<String>) -> Result<T, Error> {
    Err(Error::Parse {
        line,
        message: message.into(),
    })
}

/// Join continuation lines, drop comments and split into tokens. The first
/// line of a SPICE deck is its title, whatever it contains.
fn logical_lines(text: &str) -> (String, Vec<Line>) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines: Vec<Line> = Vec::new();
    let mut raw = text.lines().enumerate();
    let title = raw
        .next()
        .map(|(_, l)| l.trim().trim_start_matches('*').trim().to_string())
        .unwrap_or_default();
    for (i, line) in raw {
        let line = line.split(';').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('*') {
            continue;
        }
        let spaced: String = line
            .chars()
            .flat_map(|c| match c {
                '(' | ')' | ',' => vec![' '],
                '=' => vec![' ', '=', ' '],
                c => vec![c],
            })
            .collect();
        let mut tokens: Vec<String> = spaced.split_whitespace().map(str::to_string).collect();
        if let Some(rest) = line.strip_prefix('+') {
            if let Some(prev) = lines.last_mut() {
                if tokens.first().map(String::as_str) == Some("+") {
                    tokens.remove(0);
                } else if !rest.is_empty() {
                    tokens[0] = tokens[0][1..].to_string();
                }
                prev.tokens.extend(tokens);
                continue;
            }
        }
        lines.push(Line { no: i + 1, tokens });
    }
    (title, lines)
}

#[derive(Clone, Copy)]
enum Model {
    Diode(DiodeModel),
    Bjt(BjtModel),
    Jfet(JfetModel),
    /// `beta` holds `KP / 2` until an instance gives its width and length.
    Mosfet(MosfetModel),
    Triode(TriodeModel),
    Pentode(PentodeModel),
}

/// What values a model parameter may take.
#[derive(Clone, Copy, PartialEq)]
enum Sign {
    /// Above zero.
    Pos,
    /// Zero or above.
    Zero,
    Any,
}
use Sign::{Any, Pos, Zero};

/// Parameters of each model type with their defaults, in the order
/// `parse_model` reads them back.
type ModelSpec = &'static [(&'static str, f64, Sign)];

fn model_spec(kind: &str) -> Option<ModelSpec> {
    Some(match kind {
        "d" => &[
            ("is", 1e-14, Pos),
            ("n", 1.0, Pos),
            ("tt", 0.0, Zero),
            ("cjo", 0.0, Zero),
            ("vj", 1.0, Pos),
            ("m", 0.5, Pos),
            ("fc", 0.5, Zero),
            ("rs", 0.0, Zero),
            ("bv", 0.0, Zero),
            ("ibv", 1e-3, Pos),
            // What only matters away from the nominal temperature, or for
            // noise: read, and without effect at 27 °C.
            ("eg", 1.11, Any),
            ("xti", 3.0, Any),
            ("kf", 0.0, Any),
            ("af", 1.0, Any),
            ("tnom", 27.0, Any),
        ],
        // An Early voltage of zero stands for none, as in SPICE.
        "npn" | "pnp" => &[
            ("is", 1e-16, Pos),
            ("bf", 100.0, Pos),
            ("br", 1.0, Pos),
            ("vaf", 0.0, Zero),
            ("var", 0.0, Zero),
            ("tf", 0.0, Zero),
            ("tr", 0.0, Zero),
            ("cje", 0.0, Zero),
            ("vje", 0.75, Pos),
            ("mje", 0.33, Pos),
            ("cjc", 0.0, Zero),
            ("vjc", 0.75, Pos),
            ("mjc", 0.33, Pos),
            ("fc", 0.5, Zero),
            // Gummel-Poon: zero stands for none, as in SPICE; `rbm` is
            // `rb` unless given.
            ("nf", 1.0, Pos),
            ("nr", 1.0, Pos),
            ("ise", 0.0, Zero),
            ("ne", 1.5, Pos),
            ("isc", 0.0, Zero),
            ("nc", 2.0, Pos),
            ("ikf", 0.0, Zero),
            ("ikr", 0.0, Zero),
            ("rb", 0.0, Zero),
            ("irb", 0.0, Zero),
            ("rbm", f64::NAN, Any),
            ("re", 0.0, Zero),
            ("rc", 0.0, Zero),
            ("xtf", 0.0, Zero),
            ("vtf", 0.0, Zero),
            ("itf", 0.0, Zero),
            // Not simulated: refused below unless at their default.
            ("ptf", 0.0, Any),
            ("xcjc", 1.0, Any),
            ("cjs", 0.0, Any),
            ("vjs", 0.75, Any),
            ("mjs", 0.0, Any),
            // What only matters away from the nominal temperature, or for
            // noise: read, and without effect at 27 °C.
            ("xtb", 0.0, Any),
            ("eg", 1.11, Any),
            ("xti", 3.0, Any),
            ("kf", 0.0, Any),
            ("af", 1.0, Any),
            ("tnom", 27.0, Any),
        ],
        "njf" | "pjf" => &[
            ("vto", -2.0, Any),
            ("beta", 1e-4, Pos),
            ("lambda", 0.0, Zero),
            ("is", 1e-14, Pos),
            ("cgs", 0.0, Zero),
            ("cgd", 0.0, Zero),
            ("pb", 1.0, Pos),
            ("fc", 0.5, Zero),
        ],
        "nmos" | "pmos" => &[
            ("level", 1.0, Pos),
            ("vto", 0.0, Any),
            ("kp", 2e-5, Pos),
            ("lambda", 0.0, Zero),
            ("is", 1e-14, Pos),
        ],
        // Defaults are Dempwolf and Zölzer's fit of a 12AX7: "A
        // physically-motivated triode model for circuit simulations",
        // DAFx-11, Table 1, column RSD-1. Its mu is 103.2; LiveSPICE's 83.5
        // is the mu of its Child-Langmuir 12AX7, not of this fit.
        "dztriode" => &[
            ("g", 2.242e-3, Pos),
            ("mu", 103.2, Pos),
            ("gamma", 1.26, Pos),
            ("c", 3.4, Pos),
            ("gg", 6.177e-4, Pos),
            ("xi", 1.314, Pos),
            ("cg", 9.901, Pos),
            ("ig0", 8.025e-8, Any),
        ],
        "cltriode" => &[("mu", 100.0, Pos), ("k", 1.73e-6, Pos)],
        // Defaults are Koren's fit of a 6V6.
        "pentode" => &[
            ("mu", 10.7, Pos),
            ("ex", 1.31, Pos),
            ("kg1", 1672.0, Pos),
            ("kg2", 4500.0, Pos),
            ("kp", 41.16, Pos),
            ("kvb", 12.7, Pos),
            ("rgk", 2e4, Pos),
            ("vg", 13.0, Any),
            ("kn", 3.0, Pos),
        ],
        _ => return None,
    })
}

struct Subckt {
    ports: Vec<String>,
    body: Vec<Line>,
}

/// `key = value` pairs starting at `tokens[from]`.
fn params(line: &Line, from: usize) -> Result<Vec<(String, String)>, Error> {
    let t = &line.tokens[from.min(line.tokens.len())..];
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        if i + 2 < t.len() && t[i + 1] == "=" {
            out.push((t[i].to_ascii_lowercase(), t[i + 2].clone()));
            i += 3;
        } else {
            return err(line.no, format!("expected `name=value`, found `{}`", t[i]));
        }
    }
    Ok(out)
}

fn number(line: &Line, token: &str) -> Result<f64, Error> {
    match parse_value(token) {
        Some(v) => Ok(v),
        None if token.starts_with('{') => err(
            line.no,
            format!("parameter expressions such as `{token}` are not supported"),
        ),
        None => err(line.no, format!("`{token}` is not a number")),
    }
}

fn parse_model(line: &Line, warnings: &mut Vec<String>) -> Result<(String, Model), Error> {
    let t = &line.tokens;
    if t.len() < 3 {
        return err(line.no, ".model needs a name and a type");
    }
    let name = t[1].to_ascii_lowercase();
    let kind = t[2].to_ascii_lowercase();
    let Some(spec) = model_spec(&kind) else {
        return err(
            line.no,
            format!(
                "model type `{kind}` is not supported (D, NPN, PNP, NJF, PJF, NMOS, PMOS, DZTRIODE, CLTRIODE and PENTODE are)"
            ),
        );
    };
    let mut v: Vec<f64> = spec.iter().map(|p| p.1).collect();
    let mut ignored = Vec::new();
    for (key, value) in params(line, 3)? {
        let value = number(line, &value)?;
        // Other spellings in the wild.
        let key = match key.as_str() {
            "cj0" => "cjo".to_string(),
            "va" => "vaf".to_string(),
            "vb" => "var".to_string(),
            _ => key,
        };
        match spec.iter().position(|p| p.0 == key) {
            Some(at) => v[at] = value,
            None => ignored.push(key),
        }
    }
    for (&(key, _, sign), &value) in spec.iter().zip(&v) {
        if sign == Pos && value <= 0.0 {
            return err(line.no, format!("model `{name}`: `{key}` must be positive"));
        }
        if sign == Zero && value < 0.0 {
            return err(
                line.no,
                format!("model `{name}`: `{key}` must not be negative"),
            );
        }
    }
    // A depletion layer: its exponent and the point where its tangent
    // takes over must both stay below one.
    let layer = |cj0: f64, vj: f64, m: f64, fc: f64| -> Result<Depletion, Error> {
        if m >= 1.0 || fc >= 1.0 {
            return err(
                line.no,
                format!("model `{name}`: junction exponents and `fc` must be below 1"),
            );
        }
        Ok(Depletion { cj0, vj, m, fc })
    };
    let inverse = |x: f64| if x > 0.0 { 1.0 / x } else { 0.0 };
    if !ignored.is_empty() {
        let simulated: Vec<String> = spec.iter().map(|p| p.0.to_ascii_uppercase()).collect();
        warnings.push(format!(
            "line {}: model `{name}`: parameter(s) {} ignored; a {} model simulates {} only",
            line.no,
            ignored.join(", "),
            kind.to_ascii_uppercase(),
            simulated.join(", ")
        ));
    }
    let get = |key: &str| v[spec.iter().position(|p| p.0 == key).unwrap()];
    // The simulation runs at 27 °C: parameters measured at another
    // temperature would need moving to it, which is not done.
    if matches!(kind.as_str(), "d" | "npn" | "pnp") && get("tnom") != 27.0 {
        return err(
            line.no,
            format!("model `{name}`: TNOM other than 27 °C is not supported"),
        );
    }
    let model = match kind.as_str() {
        "d" => Model::Diode(DiodeModel {
            is: v[0],
            n: v[1],
            tt: v[2],
            depletion: layer(v[3], v[4], v[5], v[6])?,
            rs: get("rs"),
            bv: get("bv"),
            ibv: get("ibv"),
        }),
        "npn" | "pnp" => {
            for (key, default, what) in [
                ("ptf", 0.0, "excess phase (PTF)"),
                (
                    "xcjc",
                    1.0,
                    "a base-collector capacitance split across the base resistance (XCJC)",
                ),
                ("cjs", 0.0, "a substrate junction (CJS)"),
            ] {
                if get(key) != default {
                    return err(line.no, format!("model `{name}`: {what} is not supported"));
                }
            }
            let rb = get("rb");
            let rbm = if get("rbm").is_nan() { rb } else { get("rbm") };
            if rbm > rb {
                return err(
                    line.no,
                    format!("model `{name}`: `rbm` must not exceed `rb`"),
                );
            }
            let vtf = get("vtf");
            Model::Bjt(BjtModel {
                pnp: kind == "pnp",
                is: v[0],
                bf: v[1],
                br: v[2],
                nf: get("nf"),
                nr: get("nr"),
                ise: get("ise"),
                ne: get("ne"),
                isc: get("isc"),
                nc: get("nc"),
                inv_vaf: inverse(v[3]),
                inv_var: inverse(v[4]),
                inv_ikf: inverse(get("ikf")),
                inv_ikr: inverse(get("ikr")),
                tf: v[5],
                tr: v[6],
                xtf: get("xtf"),
                inv_vtf: inverse(1.44 * vtf),
                itf: get("itf"),
                be: layer(v[7], v[8], v[9], v[13])?,
                bc: layer(v[10], v[11], v[12], v[13])?,
                rb,
                rbm,
                irb: get("irb"),
                re: get("re"),
                rc: get("rc"),
            })
        }
        // SPICE's JFET junctions grade as a square root.
        "njf" | "pjf" => Model::Jfet(JfetModel {
            p_channel: kind == "pjf",
            vto: v[0],
            beta: v[1],
            lambda: v[2],
            is: v[3],
            gs: layer(v[4], v[6], 0.5, v[7])?,
            gd: layer(v[5], v[6], 0.5, v[7])?,
        }),
        "nmos" | "pmos" => {
            if v[0] != 1.0 {
                return err(
                    line.no,
                    format!("model `{name}`: only LEVEL=1 MOSFETs are supported"),
                );
            }
            Model::Mosfet(MosfetModel {
                p_channel: kind == "pmos",
                vto: v[1],
                beta: v[2] / 2.0,
                lambda: v[3],
                is: v[4],
            })
        }
        "dztriode" => Model::Triode(TriodeModel::DempwolfZolzer {
            g: v[0],
            mu: v[1],
            gamma: v[2],
            c: v[3],
            gg: v[4],
            xi: v[5],
            cg: v[6],
            ig0: v[7].max(0.0),
        }),
        "cltriode" => Model::Triode(TriodeModel::ChildLangmuir { mu: v[0], k: v[1] }),
        _ => Model::Pentode(PentodeModel {
            mu: v[0],
            ex: v[1],
            kg1: v[2],
            kg2: v[3],
            kp: v[4],
            kvb: v[5],
            rgk: v[6],
            vg: v[7],
            kn: v[8],
        }),
    };
    Ok((name, model))
}

/// A diode `area` times the size of its model: currents and capacitances
/// grow with it, the series resistance shrinks.
fn diode_of_area(mut d: DiodeModel, area: f64) -> DiodeModel {
    d.is *= area;
    d.ibv *= area;
    d.depletion.cj0 *= area;
    d.rs /= area;
    d
}

/// A transistor `area` times the size of its model, as SPICE scales it.
fn bjt_of_area(mut q: BjtModel, area: f64) -> BjtModel {
    q.is *= area;
    q.ise *= area;
    q.isc *= area;
    q.inv_ikf /= area;
    q.inv_ikr /= area;
    q.itf *= area;
    q.be.cj0 *= area;
    q.bc.cj0 *= area;
    q.rb /= area;
    q.rbm /= area;
    q.re /= area;
    q.rc /= area;
    q
}

struct Builder {
    nodes: Vec<String>,
    node_index: HashMap<String, usize>,
    elements: Vec<Element>,
    names: HashMap<String, usize>,
    warnings: Vec<String>,
    models: HashMap<String, Model>,
    subckts: HashMap<String, Subckt>,
    input: Option<(usize, String)>,
    output: Option<(usize, String, Option<String>)>,
    /// Current-controlled sources waiting for their controlling source:
    /// `(element, flattened control name, line)`.
    pending: Vec<(usize, String, usize)>,
}

/// Where a line is being expanded: the instance path (`""` at top level)
/// and what the enclosing subcircuit's port names are bound to.
struct Scope<'a> {
    path: &'a str,
    ports: &'a HashMap<String, usize>,
    depth: usize,
}

impl Builder {
    fn node(&mut self, name: &str, scope: &Scope) -> usize {
        let lower = name.to_ascii_lowercase();
        if lower == "0" || lower == "gnd" {
            return GROUND;
        }
        if let Some(&ix) = scope.ports.get(&lower) {
            return ix;
        }
        let full = if scope.path.is_empty() {
            name.to_string()
        } else {
            format!("{}.{}", scope.path, name)
        };
        let key = full.to_ascii_lowercase();
        if let Some(&ix) = self.node_index.get(&key) {
            return ix;
        }
        self.nodes.push(full);
        self.node_index.insert(key, self.nodes.len() - 1);
        self.nodes.len() - 1
    }

    fn push(
        &mut self,
        line: &Line,
        scope: &Scope,
        nodes: Vec<usize>,
        kind: Kind,
    ) -> Result<(), Error> {
        let local = &line.tokens[0];
        let name = if scope.path.is_empty() {
            local.clone()
        } else {
            format!("{}.{}", local, scope.path)
        };
        if self
            .names
            .insert(name.to_ascii_lowercase(), self.elements.len())
            .is_some()
        {
            return err(line.no, format!("`{name}` is defined twice"));
        }
        self.elements.push(Element {
            gang: None,
            name,
            nodes,
            kind,
        });
        Ok(())
    }

    fn nodes(&mut self, line: &Line, scope: &Scope, count: usize) -> Result<Vec<usize>, Error> {
        if line.tokens.len() < 1 + count {
            return err(line.no, format!("`{}` needs {count} nodes", line.tokens[0]));
        }
        Ok((1..=count)
            .map(|i| self.node(&line.tokens[i], scope))
            .collect())
    }

    /// The area factor of a device, `t[at]` if given (bare or as
    /// `area=...`), one if not; nothing may follow it.
    fn area(&mut self, line: &Line, at: usize) -> Result<f64, Error> {
        let t = &line.tokens;
        let area = match t.len().saturating_sub(at) {
            0 => return Ok(1.0),
            1 => number(line, &t[at])?,
            3 if t[at].eq_ignore_ascii_case("area") && t[at + 1] == "=" => {
                number(line, &t[at + 2])?
            }
            _ => {
                return err(
                    line.no,
                    format!("`{}`: `{}` is not supported", t[0], t[at..].join(" ")),
                )
            }
        };
        if area <= 0.0 {
            return err(line.no, format!("`{}`: the area must be positive", t[0]));
        }
        Ok(area)
    }

    /// Value of a two-terminal passive, plus a warning for anything after it.
    fn passive(&mut self, line: &Line, what: &str) -> Result<f64, Error> {
        let t = &line.tokens;
        if t.len() < 4 {
            return err(line.no, format!("`{}` needs two nodes and a {what}", t[0]));
        }
        let v = number(line, &t[3])?;
        if v <= 0.0 {
            return err(line.no, format!("`{}`: {what} must be positive", t[0]));
        }
        if t.len() > 4 {
            self.warnings.push(format!(
                "line {}: `{}`: `{}` ignored",
                line.no,
                t[0],
                t[4..].join(" ")
            ));
        }
        Ok(v)
    }

    /// What an independent source gives: `<value>`, `DC <value>` or nothing,
    /// then possibly `SIN(...)` or `PULSE(...)`, a range for its frequency
    /// and a gang. Returns the DC value, the wave and the gang.
    fn source(&mut self, line: &Line) -> Result<(f64, Option<Wave>, Option<String>), Error> {
        let t = &line.tokens;
        let mut at = 3.min(t.len());
        if t.get(at).is_some_and(|s| s.eq_ignore_ascii_case("dc")) {
            at += 1;
        }
        let mut dc = 0.0;
        if let Some(v) = t.get(at).and_then(|s| parse_value(s)) {
            dc = v;
            at += 1;
        }
        let function = t.get(at).map(|s| s.to_ascii_lowercase());
        if !matches!(function.as_deref(), Some("sin" | "pulse")) {
            if at < t.len() {
                self.warnings.push(format!(
                    "line {}: `{}`: `{}` ignored, only DC, SIN and PULSE sources are simulated",
                    line.no,
                    t[0],
                    t[at..].join(" ")
                ));
            }
            return Ok((dc, None, None));
        }
        at += 1;
        // The function's arguments end where `name=value` pairs start.
        let mut args = Vec::new();
        while at < t.len() && t.get(at + 1).is_none_or(|next| next != "=") {
            args.push(number(line, &t[at])?);
            at += 1;
        }
        let arg = |i: usize| args.get(i).copied().unwrap_or(0.0);
        let unsupported = |what: &str| err(line.no, format!("`{}`: {what}", t[0]));
        let (shape, hertz) = if function.as_deref() == Some("sin") {
            // SIN(offset amplitude frequency [delay damping phase])
            if args.len() < 3 || args.len() > 6 {
                return unsupported("SIN takes an offset, an amplitude and a frequency");
            }
            if arg(3) != 0.0 || arg(4) != 0.0 {
                return unsupported("a SIN source with a delay or a damping is not supported");
            }
            let shape = Shape::Sine {
                offset: arg(0),
                amplitude: arg(1),
                phase: arg(5) / 360.0,
            };
            (shape, arg(2))
        } else {
            // PULSE(low high delay rise fall width period)
            if args.len() != 7 {
                return unsupported(
                    "PULSE takes a low and a high value, a delay, a rise, a fall and a width time, and a period",
                );
            }
            let (rise, fall, width, period) = (arg(3), arg(4), arg(5), arg(6));
            if arg(2) != 0.0 {
                return unsupported("a PULSE source with a delay is not supported");
            }
            if rise < 0.0 || fall < 0.0 || width < 0.0 || period <= 0.0 {
                return unsupported("the times of a PULSE must not be negative");
            }
            if rise + width + fall > period * (1.0 + 1e-9) {
                return unsupported("the rise, width and fall of a PULSE exceed its period");
            }
            let shape = Shape::Pulse {
                low: arg(0),
                high: arg(1),
                rise: rise / period,
                width: width / period,
                fall: fall / period,
            };
            (shape, 1.0 / period)
        };
        if !(hertz > 0.0 && hertz.is_finite()) {
            return unsupported("the frequency of a source must be positive");
        }
        let (mut min, mut max, mut gang) = (None, None, None);
        for (key, value) in params(line, at)? {
            match key.as_str() {
                "gang" => gang = Some(value),
                "min" => min = Some(number(line, &value)?),
                "max" => max = Some(number(line, &value)?),
                other => return err(line.no, format!("unknown source parameter `{other}`")),
            }
        }
        let (range, pos) = match (min, max) {
            (None, None) => (None, 0.5),
            (Some(min), Some(max)) if min > 0.0 && max > min && (min..=max).contains(&hertz) => {
                (Some((min, max)), (hertz / min).ln() / (max / min).ln())
            }
            _ => {
                return unsupported(
                    "a frequency range is `min=<hertz> max=<hertz>`, positive, min below max, around the source's own frequency",
                )
            }
        };
        if gang.is_some() && range.is_none() {
            return err(line.no, "only a source with `min` and `max` can be ganged");
        }
        let wave = Wave {
            shape,
            hertz,
            range,
            pos,
        };
        Ok((dc, Some(wave), gang))
    }

    fn element(&mut self, line: &Line, scope: &Scope) -> Result<(), Error> {
        let t = &line.tokens;
        let letter = t[0].chars().next().unwrap().to_ascii_lowercase();
        match letter {
            'r' | 'c' | 'l' => {
                let (what, make): (&str, fn(f64) -> Kind) = match letter {
                    'r' => ("resistance", |r| Kind::Resistor { r }),
                    'c' => ("capacitance", |c| Kind::Capacitor { c }),
                    _ => ("inductance", |l| Kind::Inductor { l }),
                };
                let v = self.passive(line, what)?;
                let nodes = self.nodes(line, scope, 2)?;
                if nodes[0] == nodes[1] {
                    self.warnings.push(format!(
                        "line {}: `{}` has both ends on the same node, dropped",
                        line.no, t[0]
                    ));
                    return Ok(());
                }
                self.push(line, scope, nodes, make(v))
            }
            'v' | 'i' => {
                let nodes = self.nodes(line, scope, 2)?;
                let (dc, wave, gang) = self.source(line)?;
                let kind = if letter == 'v' {
                    Kind::VSource { dc, wave }
                } else {
                    Kind::ISource { dc, wave }
                };
                self.push(line, scope, nodes, kind)?;
                self.elements.last_mut().unwrap().gang = gang;
                Ok(())
            }
            'g' | 'e' => {
                let nodes = self.nodes(line, scope, 4)?;
                if t.len() != 6 {
                    return err(line.no, format!("`{}` needs four nodes and a gain", t[0]));
                }
                let v = number(line, &t[5])?;
                let kind = if letter == 'g' {
                    Kind::Vccs { g: v }
                } else {
                    Kind::Vcvs { gain: v }
                };
                self.push(line, scope, nodes, kind)
            }
            'd' => {
                let nodes = self.nodes(line, scope, 2)?;
                let Some(model) = t.get(3) else {
                    return err(line.no, format!("`{}` needs a model name", t[0]));
                };
                let Some(Model::Diode(diode)) =
                    self.models.get(&model.to_ascii_lowercase()).copied()
                else {
                    return err(line.no, format!("`{model}` is not a known diode model"));
                };
                let area = self.area(line, 4)?;
                let diode = diode_of_area(diode, area);
                // Anode, cathode, and the anode inside the series
                // resistance.
                let mut nodes = nodes;
                let inner = if diode.rs > 0.0 {
                    self.node(&format!("{}#a", t[0]), scope)
                } else {
                    nodes[0]
                };
                nodes.push(inner);
                self.push(line, scope, nodes, Kind::Diode(diode))
            }
            'q' => {
                // Q c b e [substrate] model [area]
                let known = |at: usize| {
                    t.get(at).is_some_and(|m| {
                        matches!(
                            self.models.get(&m.to_ascii_lowercase()),
                            Some(Model::Bjt(_))
                        )
                    })
                };
                let model_at = if known(4) {
                    4
                } else if known(5) {
                    5
                } else if t.len() < 5 {
                    return err(
                        line.no,
                        format!("`{}` needs collector, base, emitter and a model", t[0]),
                    );
                } else {
                    let model = &t[t.len().min(6) - 1];
                    return err(line.no, format!("`{model}` is not a known BJT model"));
                };
                let mut nodes = self.nodes(line, scope, 3)?;
                let Some(Model::Bjt(bjt)) =
                    self.models.get(&t[model_at].to_ascii_lowercase()).copied()
                else {
                    unreachable!("checked above");
                };
                let area = self.area(line, model_at + 1)?;
                let bjt = bjt_of_area(bjt, area);
                // Collector, base, emitter, then the same three inside
                // their resistances.
                for (at, r, tag) in [(0, bjt.rc, "c"), (1, bjt.rb, "b"), (2, bjt.re, "e")] {
                    let inner = if r > 0.0 {
                        self.node(&format!("{}#{tag}", t[0]), scope)
                    } else {
                        nodes[at]
                    };
                    nodes.push(inner);
                }
                self.push(line, scope, nodes, Kind::Bjt(bjt))
            }
            'm' => {
                // M drain gate source bulk <model> [W=<metres> L=<metres>]
                let nodes = self.nodes(line, scope, 4)?;
                let Some(model) = t.get(5) else {
                    return err(
                        line.no,
                        format!("`{}` needs drain, gate, source, bulk and a model", t[0]),
                    );
                };
                let Some(Model::Mosfet(mut mosfet)) =
                    self.models.get(&model.to_ascii_lowercase()).copied()
                else {
                    return err(line.no, format!("`{model}` is not a known MOSFET model"));
                };
                // SPICE's default channel is as wide as it is long.
                let (mut width, mut length) = (1e-4, 1e-4);
                for (key, value) in params(line, 6)? {
                    let v = number(line, &value)?;
                    match key.as_str() {
                        "w" if v > 0.0 => width = v,
                        "l" if v > 0.0 => length = v,
                        "w" | "l" => {
                            return err(line.no, format!("`{}`: `{key}` must be positive", t[0]))
                        }
                        other => {
                            return err(line.no, format!("unknown MOSFET parameter `{other}`"))
                        }
                    }
                }
                mosfet.beta *= width / length;
                self.push(line, scope, nodes, Kind::Mosfet(mosfet))
            }
            'p' => {
                // P high wiper low <resistance> [taper=lin|log|antilog] [pos=0..1]
                let nodes = self.nodes(line, scope, 3)?;
                if t.len() < 5 {
                    return err(
                        line.no,
                        format!("`{}` needs high, wiper, low and a resistance", t[0]),
                    );
                }
                let r = number(line, &t[4])?;
                if r <= 0.0 {
                    return err(line.no, format!("`{}`: resistance must be positive", t[0]));
                }
                let (mut taper, mut pos, mut gang) = (Taper::Linear, 0.5, None);
                for (key, value) in params(line, 5)? {
                    match key.as_str() {
                        "gang" => gang = Some(value),
                        "taper" => {
                            taper = match value.to_ascii_lowercase().as_str() {
                                "lin" | "linear" | "b" => Taper::Linear,
                                "log" | "audio" | "a" => Taper::Log,
                                "antilog" | "revlog" | "c" => Taper::AntiLog,
                                other => {
                                    return err(
                                        line.no,
                                        format!("unknown taper `{other}` (lin, log, antilog)"),
                                    )
                                }
                            }
                        }
                        "pos" => {
                            pos = number(line, &value)?;
                            if !(0.0..=1.0).contains(&pos) {
                                return err(line.no, "pos must be between 0 and 1");
                            }
                        }
                        other => {
                            return err(
                                line.no,
                                format!("unknown potentiometer parameter `{other}`"),
                            )
                        }
                    }
                }
                if nodes[0] == nodes[1] && nodes[1] == nodes[2] {
                    return err(
                        line.no,
                        format!("`{}` has all three terminals on one node", t[0]),
                    );
                }
                self.push(line, scope, nodes, Kind::Pot { r, taper, pos })?;
                self.elements.last_mut().unwrap().gang = gang;
                Ok(())
            }
            'j' => {
                let nodes = self.nodes(line, scope, 3)?;
                let model = match t.len() {
                    5 => &t[4],
                    _ => {
                        return err(
                            line.no,
                            format!("`{}` needs drain, gate, source and a model", t[0]),
                        )
                    }
                };
                let Some(Model::Jfet(jfet)) = self.models.get(&model.to_ascii_lowercase()).copied()
                else {
                    return err(line.no, format!("`{model}` is not a known JFET model"));
                };
                self.push(line, scope, nodes, Kind::Jfet(jfet))
            }
            'u' => {
                // U plate grid cathode <triode model>
                // U plate grid screen cathode <pentode model>
                let model = &t[t.len() - 1];
                match self.models.get(&model.to_ascii_lowercase()).copied() {
                    Some(Model::Triode(triode)) if t.len() == 5 => {
                        let nodes = self.nodes(line, scope, 3)?;
                        self.push(line, scope, nodes, Kind::Triode(triode))
                    }
                    Some(Model::Pentode(pentode)) if t.len() == 6 => {
                        let nodes = self.nodes(line, scope, 4)?;
                        self.push(line, scope, nodes, Kind::Pentode(pentode))
                    }
                    Some(Model::Triode(_)) => err(
                        line.no,
                        format!(
                            "`{}`: a triode takes plate, grid, cathode and a model",
                            t[0]
                        ),
                    ),
                    Some(Model::Pentode(_)) => err(
                        line.no,
                        format!(
                            "`{}`: a pentode takes plate, grid, screen, cathode and a model",
                            t[0]
                        ),
                    ),
                    _ => err(line.no, format!("`{model}` is not a known tube model")),
                }
            }
            'f' => {
                // F plus minus <voltage source> <gain>
                let nodes = self.nodes(line, scope, 2)?;
                if t.len() != 5 {
                    return err(
                        line.no,
                        format!("`{}` needs two nodes, a voltage source and a gain", t[0]),
                    );
                }
                let gain = number(line, &t[4])?;
                let control = if scope.path.is_empty() {
                    t[3].clone()
                } else {
                    format!("{}.{}", t[3], scope.path)
                };
                self.pending.push((self.elements.len(), control, line.no));
                self.push(
                    line,
                    scope,
                    nodes,
                    Kind::Cccs {
                        gain,
                        control: usize::MAX,
                    },
                )
            }
            'a' => {
                // A out+ out- in+ in- delay=<seconds>
                // A out+ out- in+ in- min=<seconds> max=<seconds> [pos=0..1] [sweep=<node>]
                let mut nodes = self.nodes(line, scope, 4)?;
                let (mut seconds, mut min, mut max, mut pos) = (None, None, None, 0.5);
                let (mut gang, mut sweep) = (None, None);
                for (key, value) in params(line, 5)? {
                    if key == "gang" {
                        gang = Some(value);
                        continue;
                    }
                    if key == "sweep" {
                        sweep = Some(self.node(&value, scope));
                        continue;
                    }
                    let v = number(line, &value)?;
                    match key.as_str() {
                        "delay" => seconds = Some(v),
                        "min" => min = Some(v),
                        "max" => max = Some(v),
                        "pos" if (0.0..=1.0).contains(&v) => pos = v,
                        "pos" => return err(line.no, "pos must be between 0 and 1"),
                        other => return err(line.no, format!("unknown delay parameter `{other}`")),
                    }
                }
                let kind = match (seconds, min, max) {
                    (Some(seconds), None, None) if seconds > 0.0 => Kind::Delay {
                        seconds,
                        range: None,
                        pos,
                        swept: false,
                    },
                    (None, Some(min), Some(max)) if min > 0.0 && max > min => Kind::Delay {
                        seconds: delay_seconds(0.0, Some((min, max)), pos),
                        range: Some((min, max)),
                        pos,
                        swept: sweep.is_some(),
                    },
                    _ => {
                        return err(
                            line.no,
                            format!(
                                "`{}` needs either `delay=<seconds>` or `min=<seconds> max=<seconds>`, positive, min below max",
                                t[0]
                            ),
                        )
                    }
                };
                if (gang.is_some() || sweep.is_some())
                    && !matches!(kind, Kind::Delay { range: Some(_), .. })
                {
                    return err(
                        line.no,
                        "only a delay with `min` and `max` can be ganged or swept",
                    );
                }
                nodes.extend(sweep);
                self.push(line, scope, nodes, kind)?;
                self.elements.last_mut().unwrap().gang = gang;
                Ok(())
            }
            'x' => self.instance(line, scope),
            other => err(
                line.no,
                format!(
                    "element type `{}` is not supported (R C L V I G E F D Q J M U P A X are)",
                    other.to_ascii_uppercase()
                ),
            ),
        }
    }

    fn instance(&mut self, line: &Line, scope: &Scope) -> Result<(), Error> {
        let t = &line.tokens;
        if t.len() < 2 {
            return err(line.no, format!("`{}` needs a subcircuit name", t[0]));
        }
        if t.iter().any(|s| s == "=") {
            return err(line.no, "subcircuit parameters are not supported");
        }
        if scope.depth >= 16 {
            return err(
                line.no,
                "subcircuits nested too deeply (recursive definition?)",
            );
        }
        let sub_name = t[t.len() - 1].to_ascii_lowercase();
        let actual: Vec<usize> = t[1..t.len() - 1]
            .iter()
            .map(|n| self.node(n, scope))
            .collect();
        let Some(sub) = self.subckts.get(&sub_name) else {
            return err(line.no, format!("unknown subcircuit `{sub_name}`"));
        };
        if sub.ports.len() != actual.len() {
            return err(
                line.no,
                format!(
                    "subcircuit `{sub_name}` has {} ports, {} given",
                    sub.ports.len(),
                    actual.len()
                ),
            );
        }
        let ports: HashMap<String, usize> = sub.ports.iter().cloned().zip(actual).collect();
        let body = sub.body.clone();
        let path = if scope.path.is_empty() {
            t[0].clone()
        } else {
            format!("{}.{}", scope.path, t[0])
        };
        let inner = Scope {
            path: &path,
            ports: &ports,
            depth: scope.depth + 1,
        };
        for l in &body {
            self.element(l, &inner)?;
        }
        Ok(())
    }
}

pub(crate) fn parse(text: &str) -> Result<Netlist, Error> {
    let (title, lines) = logical_lines(text);
    let mut b = Builder {
        nodes: vec!["0".to_string()],
        node_index: HashMap::new(),
        elements: Vec::new(),
        names: HashMap::new(),
        warnings: Vec::new(),
        models: HashMap::new(),
        subckts: HashMap::new(),
        input: None,
        output: None,
        pending: Vec::new(),
    };

    // First pass: models and subcircuit definitions, which may come after
    // their uses.
    let mut top: Vec<Line> = Vec::new();
    let mut open: Option<(String, Subckt, usize)> = None;
    for line in lines {
        let head = line.tokens[0].to_ascii_lowercase();
        match head.as_str() {
            ".end" => break,
            ".model" => {
                let (name, model) = parse_model(&line, &mut b.warnings)?;
                b.models.insert(name, model);
            }
            ".subckt" => {
                if open.is_some() {
                    return err(line.no, "nested .subckt definitions are not supported");
                }
                if line.tokens.len() < 2 {
                    return err(line.no, ".subckt needs a name");
                }
                if line
                    .tokens
                    .iter()
                    .any(|s| s == "=" || s.eq_ignore_ascii_case("params:"))
                {
                    return err(line.no, "subcircuit parameters are not supported");
                }
                let ports = line.tokens[2..]
                    .iter()
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
                open = Some((
                    line.tokens[1].to_ascii_lowercase(),
                    Subckt {
                        ports,
                        body: Vec::new(),
                    },
                    line.no,
                ));
            }
            ".ends" => match open.take() {
                Some((name, sub, _)) => {
                    b.subckts.insert(name, sub);
                }
                None => return err(line.no, ".ends without .subckt"),
            },
            _ => {
                if let Some((_, sub, _)) = open.as_mut() {
                    if head.starts_with('.') {
                        return err(
                            line.no,
                            format!("`{head}` is not supported inside a subcircuit"),
                        );
                    }
                    sub.body.push(line);
                } else {
                    top.push(line);
                }
            }
        }
    }
    if let Some((name, _, no)) = open {
        return err(no, format!("subcircuit `{name}` is never closed by .ends"));
    }

    let no_ports = HashMap::new();
    let scope = Scope {
        path: "",
        ports: &no_ports,
        depth: 0,
    };
    for line in &top {
        let head = line.tokens[0].to_ascii_lowercase();
        match head.as_str() {
            ".input" => {
                let Some(name) = line.tokens.get(1) else {
                    return err(line.no, ".input needs the name of a voltage source");
                };
                b.input = Some((line.no, name.clone()));
            }
            ".output" => {
                let Some(node) = line.tokens.get(1) else {
                    return err(line.no, ".output needs a node");
                };
                b.output = Some((line.no, node.clone(), line.tokens.get(2).cloned()));
            }
            h if h.starts_with('.') => b.warnings.push(format!("line {}: `{h}` ignored", line.no)),
            _ => b.element(line, &scope)?,
        }
    }

    for (element, control, line) in std::mem::take(&mut b.pending) {
        let source = b.names.get(&control.to_ascii_lowercase()).copied();
        match source {
            Some(ix) if matches!(b.elements[ix].kind, Kind::VSource { .. }) => {
                if let Kind::Cccs { control, .. } = &mut b.elements[element].kind {
                    *control = ix;
                }
            }
            _ => {
                return err(
                    line,
                    format!("`{control}` is not a voltage source this element can sense"),
                )
            }
        }
    }

    // A gang is one control: its members must be of one kind.
    for (i, e) in b.elements.iter().enumerate() {
        let Some(gang) = &e.gang else { continue };
        let first = b.elements[..i].iter().find(|o| {
            o.gang
                .as_ref()
                .is_some_and(|g| g.eq_ignore_ascii_case(gang))
        });
        if let Some(first) = first {
            if std::mem::discriminant(&first.kind) != std::mem::discriminant(&e.kind) {
                return Err(Error::Unsupported(format!(
                    "gang `{gang}` mixes controls of different kinds (`{}` and `{}`)",
                    first.name, e.name
                )));
            }
        }
    }

    let (input_line, input_name) = b.input.clone().unwrap_or((0, "Vin".to_string()));
    let input = b
        .elements
        .iter()
        .position(|e| e.name.eq_ignore_ascii_case(&input_name));
    let input = match input {
        Some(ix) if matches!(b.elements[ix].kind, Kind::VSource { wave: None, .. }) => ix,
        Some(_) => {
            return err(
                input_line,
                format!("the input `{input_name}` must be a plain voltage source"),
            )
        }
        None => {
            return Err(Error::Unsupported(format!(
                "no input: add a voltage source and name it with `.input <name>` (looked for `{input_name}`)"
            )))
        }
    };

    let (output_line, out_name, ref_name) =
        b.output.clone().unwrap_or((0, "out".to_string(), None));
    let find = |name: &str| -> Result<usize, Error> {
        let lower = name.to_ascii_lowercase();
        if lower == "0" || lower == "gnd" {
            return Ok(GROUND);
        }
        b.node_index.get(&lower).copied().ok_or_else(|| {
            if output_line == 0 {
                Error::Unsupported(format!(
                    "no output: name the output node with `.output <node>` (looked for `{name}`)"
                ))
            } else {
                Error::Parse {
                    line: output_line,
                    message: format!("output node `{name}` does not exist"),
                }
            }
        })
    };
    let out = find(&out_name)?;
    let reference = match &ref_name {
        Some(r) => find(r)?,
        None => GROUND,
    };
    if out == reference {
        return Err(Error::Unsupported(
            "the output is measured between a node and itself".to_string(),
        ));
    }

    Ok(Netlist {
        title,
        nodes: b.nodes,
        elements: b.elements,
        input,
        output: (out, reference),
        warnings: b.warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_with_spice_suffixes() {
        let cases = [
            ("4.7k", 4.7e3),
            ("100n", 100e-9),
            ("1Meg", 1e6),
            ("1MEG", 1e6),
            ("10uF", 10e-6),
            ("10µF", 10e-6),
            ("1m", 1e-3),
            ("2.52e-9", 2.52e-9),
            ("1e3k", 1e6),
            ("-5", -5.0),
            ("9V", 9.0),
            ("470pF", 470e-12),
            (".5", 0.5),
            ("1f", 1e-15),
        ];
        for (text, want) in cases {
            let got = parse_value(text).unwrap_or_else(|| panic!("{text} did not parse"));
            assert!((got - want).abs() <= 1e-12 * want.abs(), "{text}: {got}");
        }
        for bad in ["", "k", "abc", "{r1}", "-"] {
            assert_eq!(parse_value(bad), None, "{bad}");
        }
    }

    #[test]
    fn title_comments_and_continuations() {
        let n = parse(
            "R1 this is the title, not a resistor\n\
             * a comment\n\
             Vin in 0 ; trailing comment\n\
             R1 in out\n\
             + 10k\n\
             C1 out 0 10n\n\
             .end\n\
             R2 out 0 1k\n",
        )
        .unwrap();
        assert_eq!(n.title, "R1 this is the title, not a resistor");
        assert_eq!(n.elements.len(), 3);
        assert_eq!(n.elements[1].kind, Kind::Resistor { r: 10e3 });
        assert_eq!(n.nodes, ["0", "in", "out"]);
        assert_eq!(n.output, (2, 0));
        assert_eq!(n.input, 0);
    }

    #[test]
    fn subcircuits_are_flattened_with_private_nodes() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             X1 in mid half\n\
             X2 mid out half\n\
             .subckt half a b\n\
             R1 a x 1k\n\
             R2 x b 1k\n\
             .ends\n",
        )
        .unwrap();
        let names: Vec<&str> = n.elements.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Vin", "R1.X1", "R2.X1", "R1.X2", "R2.X2"]);
        assert_eq!(n.nodes, ["0", "in", "mid", "X1.x", "out", "X2.x"]);
        // R2.X1 goes from X1's private node to `mid`.
        assert_eq!(n.elements[2].nodes, [3, 2]);
    }

    #[test]
    fn models_and_devices() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             D1 in out ge\n\
             Q1 out in 0 bc\n\
             .model ge D (IS=200n N=1.3)\n\
             .model bc NPN IS = 10f BF=590 BR=1 VAF=100 IKF=0.1 QCO=1\n",
        )
        .unwrap();
        assert!(matches!(
            n.elements[1].kind,
            Kind::Diode(d) if d.is == 200e-9 && d.n == 1.3 && d.tt == 0.0 && d.depletion.cj0 == 0.0
        ));
        assert!(matches!(
            n.elements[2].kind,
            Kind::Bjt(q) if !q.pnp && q.is == 10e-15 && q.bf == 590.0 && q.br == 1.0
                && q.inv_vaf == 0.01 && q.inv_var == 0.0 && q.tf == 0.0 && q.inv_ikf == 10.0
        ));
        assert_eq!(n.warnings.len(), 1);
        assert!(n.warnings[0].contains("qco"), "{:?}", n.warnings);
    }

    #[test]
    fn areas_and_resistances_inside_devices() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             D1 in out d 2\n\
             Q1 out in 0 q 0.5\n\
             Q2 out in 0 0 q area=4\n\
             Q3 out in 0 plain\n\
             .model d D IS=1n RS=1 CJO=1p\n\
             .model q NPN IS=1f IKF=0.1 RB=100 RBM=10 IRB=1u RE=1 RC=2\n\
             .model plain NPN\n",
        )
        .unwrap();
        assert!(n.warnings.is_empty(), "{:?}", n.warnings);
        let Kind::Diode(d) = n.elements[1].kind else {
            panic!()
        };
        assert_eq!((d.is, d.rs, d.depletion.cj0), (2e-9, 0.5, 2e-12));
        // The anode inside the series resistance is a node of its own.
        assert_eq!(n.nodes[n.elements[1].nodes[2]], "D1#a");
        let Kind::Bjt(q) = n.elements[2].kind else {
            panic!()
        };
        assert_eq!(
            (q.is, q.inv_ikf, q.rb, q.rbm, q.re, q.rc),
            (0.5e-15, 20.0, 200.0, 20.0, 2.0, 4.0)
        );
        assert!(q.varying_base());
        let inner: Vec<&str> = n.elements[2].nodes[3..]
            .iter()
            .map(|&i| n.nodes[i].as_str())
            .collect();
        assert_eq!(inner, ["Q1#c", "Q1#b", "Q1#e"]);
        let Kind::Bjt(q) = n.elements[3].kind else {
            panic!()
        };
        assert_eq!(q.is, 4e-15);
        // Without resistances the junctions are on the terminals.
        assert_eq!(n.elements[4].nodes[3..], n.elements[4].nodes[..3]);
        for unsupported in ["PTF=10", "XCJC=0.5", "CJS=1p", "TNOM=25"] {
            let text = format!("t\nVin in 0\nQ1 out in 0 q\n.model q NPN {unsupported}\n");
            assert!(parse(&text).is_err(), "{unsupported}");
        }
    }

    #[test]
    fn tubes_jfets_and_current_controlled_sources() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             U1 p in k ecc83\n\
             U2 p2 in s k 6v6\n\
             J1 p in k j201\n\
             X1 p p2 mirror\n\
             .subckt mirror a b\n\
             Vsense a 0 0\n\
             F1 b 0 Vsense 2\n\
             .ends\n\
             .model ecc83 DZTRIODE(MU=100)\n\
             .model 6v6 PENTODE()\n\
             .model j201 NJF(VTO=-0.8 BETA=1m)\n\
             .output p\n",
        )
        .unwrap();
        assert!(matches!(
            n.elements[1].kind,
            Kind::Triode(TriodeModel::DempwolfZolzer { mu, xi, .. }) if mu == 100.0 && xi == 1.314
        ));
        assert!(matches!(n.elements[2].kind, Kind::Pentode(p) if p.kg1 == 1672.0));
        assert_eq!(n.elements[2].nodes.len(), 4);
        assert!(matches!(n.elements[3].kind, Kind::Jfet(j) if j.vto == -0.8 && !j.p_channel));
        // The source sensed inside the subcircuit is the instance's own.
        assert_eq!(n.elements[4].name, "Vsense.X1");
        assert_eq!(
            n.elements[5].kind,
            Kind::Cccs {
                gain: 2.0,
                control: 4
            }
        );

        for bad in [
            "t\nVin in 0\nU1 a in 0 x\n.model x D()\n",
            "t\nVin in 0\nU1 a in 0 0 x\n.model x DZTRIODE()\n",
            "t\nVin in 0\nF1 a 0 R1 2\nR1 in a 1k\n",
            "t\nVin in 0\nJ1 a in 0 x\n.model x NJF(BETA=0)\n",
        ] {
            assert!(matches!(parse(bad), Err(Error::Parse { .. })), "{bad}");
        }
    }

    #[test]
    fn delay_card() {
        let n = parse(
            "t\nVin in 0\nAfixed out 0 in 0 delay=350m\nAknob wet 0 in 0 min=20m max=600m pos=0.25\n",
        )
        .unwrap();
        assert_eq!(
            n.elements[1].kind,
            Kind::Delay {
                seconds: 0.35,
                range: None,
                pos: 0.5,
                swept: false
            }
        );
        assert_eq!(n.elements[1].nodes, [2, 0, 1, 0]);
        let Kind::Delay { seconds, range, .. } = n.elements[2].kind else {
            panic!("{:?}", n.elements[2]);
        };
        assert_eq!(range, Some((0.02, 0.6)));
        // A quarter of the way, geometrically, from 20 ms to 600 ms.
        assert!((seconds - 0.02 * 30f64.powf(0.25)).abs() < 1e-12);
        for bad in [
            "t\nVin in 0\nA1 out 0 in 0\n",
            "t\nVin in 0\nA1 out 0 in 0 delay=0\n",
            "t\nVin in 0\nA1 out 0 in 0 min=1 max=0.5\n",
            "t\nVin in 0\nA1 out 0 in 0 delay=1 max=2\n",
        ] {
            assert!(matches!(parse(bad), Err(Error::Parse { .. })), "{bad}");
        }
    }

    #[test]
    fn stored_charge_and_mosfet_models() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             D1 in out slow\n\
             Q1 out in 0 bc\n\
             J1 out in 0 jf\n\
             M1 out in 0 0 fet W=20u L=2u\n\
             M2 out in 0 b pfet\n\
             .model slow D(IS=1n TT=5u CJ0=30p VJ=0.6 M=0.4)\n\
             .model bc NPN(TF=0.4n TR=50n CJE=10p CJC=4p VA=80)\n\
             .model jf NJF(CGS=3p CGD=2p PB=0.8)\n\
             .model fet NMOS(LEVEL=1 VTO=2 KP=0.1 LAMBDA=0.01)\n\
             .model pfet PMOS(VTO=-1.5)\n",
        )
        .unwrap();
        assert!(n.warnings.is_empty(), "{:?}", n.warnings);
        let layer = |cj0, vj, m| Depletion {
            cj0,
            vj,
            m,
            fc: 0.5,
        };
        assert!(matches!(
            n.elements[1].kind,
            Kind::Diode(d) if d.tt == 5e-6 && d.depletion == layer(30e-12, 0.6, 0.4)
        ));
        assert!(matches!(
            n.elements[2].kind,
            Kind::Bjt(q) if q.tf == 0.4e-9 && q.tr == 50e-9 && q.inv_vaf == 1.0 / 80.0
                && q.be == layer(10e-12, 0.75, 0.33) && q.bc == layer(4e-12, 0.75, 0.33)
        ));
        assert!(matches!(
            n.elements[3].kind,
            Kind::Jfet(j) if j.gs == layer(3e-12, 0.8, 0.5) && j.gd == layer(2e-12, 0.8, 0.5)
        ));
        // KP W / (2 L)
        assert!(matches!(
            n.elements[4].kind,
            Kind::Mosfet(m) if !m.p_channel && m.vto == 2.0 && (m.beta - 0.5).abs() < 1e-12
        ));
        assert_eq!(n.elements[4].nodes.len(), 4);
        assert!(matches!(
            n.elements[5].kind,
            Kind::Mosfet(m) if m.p_channel && m.vto == -1.5 && m.beta == 1e-5
        ));
        for bad in [
            "t\nVin in 0\nM1 a in 0 x\n.model x NMOS()\n",
            "t\nVin in 0\nM1 a in 0 0 x\n.model x NMOS(LEVEL=3)\n",
            "t\nVin in 0\nM1 a in 0 0 x W=0\n.model x NMOS()\n",
            "t\nVin in 0\nD1 a in x\n.model x D(CJO=-1p)\n",
            "t\nVin in 0\nD1 a in x\n.model x D(CJO=1p M=1)\n",
        ] {
            assert!(matches!(parse(bad), Err(Error::Parse { .. })), "{bad}");
        }
    }

    #[test]
    fn periodic_sources() {
        let n = parse(
            "t\n\
             Vin in 0\n\
             Vlfo a 0 SIN(4.5 2 5 0 0 90)\n\
             ISpeed 0 b PULSE(0 1m 0 50m 50m 0 100m) min=2 max=20 gang=Rate\n\
             Vdc c 0 DC 9\n\
             Vac d 0 1 AC 1\n\
             .output a\n",
        )
        .unwrap();
        assert_eq!(
            n.elements[1].kind,
            Kind::VSource {
                dc: 0.0,
                wave: Some(Wave {
                    shape: Shape::Sine {
                        offset: 4.5,
                        amplitude: 2.0,
                        phase: 0.25
                    },
                    hertz: 5.0,
                    range: None,
                    pos: 0.5
                })
            }
        );
        let Kind::ISource {
            wave: Some(wave), ..
        } = n.elements[2].kind
        else {
            panic!("{:?}", n.elements[2]);
        };
        assert_eq!(wave.range, Some((2.0, 20.0)));
        // 10 Hz is 70 % of the way, geometrically, from 2 Hz to 20 Hz.
        assert!((wave.pos - 10f64.ln() / 10f64.ln() * 0.69897).abs() < 1e-5);
        assert!((wave_hertz(wave.hertz, wave.range, wave.pos) - 10.0).abs() < 1e-12);
        assert_eq!(n.elements[2].gang.as_deref(), Some("Rate"));
        assert_eq!(
            n.elements[3].kind,
            Kind::VSource {
                dc: 9.0,
                wave: None
            }
        );
        assert_eq!(n.warnings.len(), 1, "{:?}", n.warnings);
        assert!(n.warnings[0].contains("AC 1"), "{:?}", n.warnings);

        // A triangle: up for half the period, down for the other half.
        let triangle = wave.shape;
        assert_eq!(triangle.at_rest(), 0.0);
        for (phase, want) in [(0.0, 0.0), (0.25, 0.5e-3), (0.5, 1e-3), (0.75, 0.5e-3)] {
            assert!((triangle.at(phase) - want).abs() < 1e-15, "{phase}");
        }
        // A square that rises at once is low before time starts.
        let square = Shape::Pulse {
            low: -1.0,
            high: 1.0,
            rise: 0.0,
            width: 0.5,
            fall: 0.0,
        };
        assert_eq!(
            (square.at_rest(), square.at(0.0), square.at(0.6)),
            (-1.0, 1.0, -1.0)
        );

        for bad in [
            "t\nVin in 0\nV1 a 0 SIN(0 1)\n",
            "t\nVin in 0\nV1 a 0 SIN(0 1 5 1m)\n",
            "t\nVin in 0\nV1 a 0 SIN(0 1 0)\n",
            "t\nVin in 0\nV1 a 0 SIN(0 1 5) min=10 max=20\n",
            "t\nVin in 0\nV1 a 0 SIN(0 1 5) gang=x\n",
            "t\nVin in 0\nV1 a 0 PULSE(0 1 0 1m 1m 1m)\n",
            "t\nVin in 0\nV1 a 0 PULSE(0 1 0 1 1 1 2)\n",
            "t\nVin in 0 SIN(0 1 5)\n",
        ] {
            assert!(matches!(parse(bad), Err(Error::Parse { .. })), "{bad}");
        }
    }

    #[test]
    fn a_delay_can_be_swept_by_a_voltage() {
        let n = parse("t\nVin in 0\nA1 out 0 in 0 min=1m max=4m sweep=lfo\nRl lfo 0 1k\n").unwrap();
        assert!(matches!(
            n.elements[1].kind,
            Kind::Delay { swept: true, .. }
        ));
        assert_eq!(n.elements[1].nodes, [2, 0, 1, 0, 3]);
        assert!(matches!(
            parse("t\nVin in 0\nA1 out 0 in 0 delay=1m sweep=lfo\n"),
            Err(Error::Parse { .. })
        ));
    }

    #[test]
    fn potentiometer_card() {
        let n = parse("t\nVin in 0\nPVol in out 0 100k taper=log pos=0.25\n").unwrap();
        assert_eq!(
            n.elements[1].kind,
            Kind::Pot {
                r: 100e3,
                taper: Taper::Log,
                pos: 0.25
            }
        );
        assert_eq!(n.elements[1].nodes, [1, 2, 0]);
        assert_eq!(n.elements[1].gang, None);

        let n =
            parse("t\nVin in 0\nP1 in a 0 10k gang=Decay\nP2 a out 0 10k taper=log gang=decay\n")
                .unwrap();
        assert_eq!(n.elements[2].gang.as_deref(), Some("decay"));
        assert!(matches!(
            parse("t\nVin in 0\nP1 in out 0 10k gang=x\nA1 d 0 in 0 min=1m max=2m gang=x\n"),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn errors_carry_the_line() {
        let cases = [
            ("t\nVin in 0\nR1 in out\n", 3),
            ("t\nVin in 0\nR1 in out abc\n", 3),
            ("t\nVin in 0\nD1 in out nomodel\n", 3),
            ("t\nVin in 0\nM1 a b c d nmos\n", 3),
            ("t\nVin in 0\nR1 in out {rval}\n", 3),
            ("t\nVin in 0\nR1 in out 1k\nR1 out 0 1k\n", 4),
            ("t\nVin in 0\nX1 in out nothing\n", 3),
        ];
        for (text, line) in cases {
            match parse(text) {
                Err(Error::Parse { line: l, .. }) => assert_eq!(l, line, "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
        assert!(matches!(
            parse("t\nR1 a out 1k\n"),
            Err(Error::Unsupported(_))
        ));
        assert!(matches!(
            parse("t\nVin in 0\nR1 in b 1k\n"),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn tapers_meet_at_the_ends_and_differ_in_the_middle() {
        for t in [Taper::Linear, Taper::Log, Taper::AntiLog] {
            assert!(t.fraction(0.0) < 5e-3 && t.fraction(0.0) > 0.0);
            assert!(t.fraction(1.0) > 1.0 - 5e-3 && t.fraction(1.0) < 1.0);
        }
        assert!(Taper::Log.fraction(0.5) < 0.5);
        assert!(Taper::AntiLog.fraction(0.5) > 0.5);
    }

    #[test]
    fn an_audio_taper_is_the_datasheet_s_ten_percent_at_half() {
        assert!((Taper::Log.fraction(0.5) - 0.10).abs() < 1e-12);
        assert!((Taper::AntiLog.fraction(0.5) - 0.90).abs() < 1e-12);
        // Two straight segments: a quarter turn is 5 %, three quarters 55 %.
        assert!((Taper::Log.fraction(0.25) - 0.05).abs() < 1e-12);
        assert!((Taper::Log.fraction(0.75) - 0.55).abs() < 1e-12);
        let mut last = 0.0;
        for i in 0..=1000 {
            let x = f64::from(i) / 1000.0;
            let (a, c) = (Taper::Log.fraction(x), Taper::AntiLog.fraction(x));
            assert!(a >= last, "not monotonic at {x}");
            assert!((a + Taper::AntiLog.fraction(1.0 - x) - 1.0).abs() < 1e-12);
            assert!(c >= a);
            last = a;
        }
    }
}
