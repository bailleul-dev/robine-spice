//! How each component is drawn: strokes in the symbol's own frame (x to the
//! right, y up, terminals where LiveSPICE puts them), to be mapped onto the
//! schematic with [`Symbol::global`](crate::Symbol::global).

use crate::Symbol;

/// A point of a symbol's frame. Halves occur, hence the floats.
pub type Local = (f32, f32);

/// One stroke of a symbol.
#[derive(Debug, Clone, PartialEq)]
pub enum Stroke {
    /// An open or closed run of straight segments.
    Line {
        /// The corners, in order.
        points: Vec<Local>,
        /// Whether the last corner joins the first.
        closed: bool,
    },
    /// A circle.
    Circle {
        /// Its centre.
        centre: Local,
        /// Its radius.
        radius: f32,
    },
}

fn line(points: &[Local]) -> Stroke {
    Stroke::Line {
        points: points.to_vec(),
        closed: false,
    }
}

fn outline(points: &[Local]) -> Stroke {
    Stroke::Line {
        points: points.to_vec(),
        closed: true,
    }
}

fn circle(centre: Local, radius: f32) -> Stroke {
    Stroke::Circle { centre, radius }
}

/// A zigzag from `(x, top)` down to `(x, bottom)`.
fn zigzag(x: f32, top: f32, bottom: f32) -> Stroke {
    let teeth = 6;
    let mut points = vec![(x, top)];
    for k in 0..teeth {
        let y = top + (bottom - top) * (k as f32 + 0.5) / teeth as f32;
        points.push((x + if k % 2 == 0 { -6.0 } else { 6.0 }, y));
    }
    points.push((x, bottom));
    line(&points)
}

/// A coil from `(x, top)` down to `(x, bottom)`, bulging towards `side`.
fn coil(x: f32, top: f32, bottom: f32, side: f32) -> Stroke {
    let (turns, steps) = (4, 6);
    let mut points = Vec::new();
    for k in 0..=turns * steps {
        let t = k as f32 / (turns * steps) as f32;
        let phase = t * turns as f32 * std::f32::consts::PI;
        points.push((x + side * 5.0 * phase.sin().abs(), top + (bottom - top) * t));
    }
    line(&points)
}

/// A small arrow head at `tip`, coming from `from`.
fn arrow(from: Local, tip: Local) -> Stroke {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let length = (dx * dx + dy * dy).sqrt().max(1e-6);
    let (ux, uy) = (dx / length, dy / length);
    let back = (tip.0 - 5.0 * ux, tip.1 - 5.0 * uy);
    outline(&[
        tip,
        (back.0 - 2.5 * uy, back.1 + 2.5 * ux),
        (back.0 + 2.5 * uy, back.1 - 2.5 * ux),
    ])
}

/// Dashes of a grid, along `y`, from `x0` to `x1`.
fn dashes(x0: f32, x1: f32, y: f32) -> Vec<Stroke> {
    let mut out = Vec::new();
    let mut x = x0;
    while x < x1 {
        out.push(line(&[(x, y), ((x + 4.0).min(x1), y)]));
        x += 7.0;
    }
    out
}

/// The strokes of a symbol. An unknown component is drawn as a box.
pub fn strokes(symbol: &Symbol) -> Vec<Stroke> {
    let attr = |key: &str| symbol.attrs.get(key).map(String::as_str);
    match symbol.kind.as_str() {
        "Resistor" => vec![
            line(&[(0.0, 20.0), (0.0, 16.0)]),
            zigzag(0.0, 16.0, -16.0),
            line(&[(0.0, -16.0), (0.0, -20.0)]),
        ],
        "VariableResistor" => vec![
            line(&[(0.0, 20.0), (0.0, 16.0)]),
            zigzag(0.0, 16.0, -16.0),
            line(&[(0.0, -16.0), (0.0, -20.0)]),
            line(&[(-8.0, -14.0), (8.0, 14.0)]),
            arrow((-8.0, -14.0), (8.0, 14.0)),
        ],
        "Potentiometer" => vec![
            line(&[(-10.0, 20.0), (-10.0, 16.0)]),
            zigzag(-10.0, 16.0, -16.0),
            line(&[(-10.0, -16.0), (-10.0, -20.0)]),
            line(&[(10.0, 0.0), (-3.0, 0.0)]),
            arrow((10.0, 0.0), (-3.0, 0.0)),
        ],
        "Capacitor" => vec![
            line(&[(0.0, 20.0), (0.0, 2.0)]),
            line(&[(-10.0, 2.0), (10.0, 2.0)]),
            line(&[(-10.0, -2.0), (10.0, -2.0)]),
            line(&[(0.0, -2.0), (0.0, -20.0)]),
        ],
        "Inductor" => vec![
            line(&[(0.0, 20.0), (0.0, 16.0)]),
            coil(0.0, 16.0, -16.0, 1.0),
            line(&[(0.0, -16.0), (0.0, -20.0)]),
        ],
        "Diode" => {
            let mut out = vec![
                line(&[(0.0, 20.0), (0.0, 10.0)]),
                outline(&[(-10.0, 10.0), (10.0, 10.0), (0.0, -10.0)]),
                line(&[(-10.0, -10.0), (10.0, -10.0)]),
                line(&[(0.0, -10.0), (0.0, -20.0)]),
            ];
            if attr("Type") == Some("Zener") {
                out.push(line(&[(-10.0, -10.0), (-10.0, -5.0)]));
                out.push(line(&[(10.0, -10.0), (10.0, -15.0)]));
            }
            out
        }
        "Ground" => vec![outline(&[(-10.0, 0.0), (10.0, 0.0), (0.0, -10.0)])],
        "Rail" => vec![line(&[(-15.0, 0.0), (15.0, 0.0)])],
        "NamedWire" => vec![
            line(&[(0.0, 0.0), (0.0, -15.0)]),
            line(&[(-6.0, -15.0), (6.0, -15.0)]),
        ],
        "Input" => vec![
            line(&[(0.0, 20.0), (0.0, 10.0)]),
            circle((0.0, 0.0), 10.0),
            line(&[(-5.0, 0.0), (-2.5, 4.0), (2.5, -4.0), (5.0, 0.0)]),
            line(&[(0.0, -10.0), (0.0, -20.0)]),
        ],
        "VoltageSource" => vec![
            line(&[(0.0, 20.0), (0.0, 10.0)]),
            circle((0.0, 0.0), 10.0),
            line(&[(-3.0, 5.0), (3.0, 5.0)]),
            line(&[(0.0, 8.0), (0.0, 2.0)]),
            line(&[(-3.0, -5.0), (3.0, -5.0)]),
            line(&[(0.0, -10.0), (0.0, -20.0)]),
        ],
        "Speaker" => vec![
            line(&[(0.0, 20.0), (0.0, 10.0)]),
            outline(&[
                (-10.0, 10.0),
                (5.0, 10.0),
                (15.0, 20.0),
                (15.0, -20.0),
                (5.0, -10.0),
                (-10.0, -10.0),
            ]),
            line(&[(0.0, -10.0), (0.0, -20.0)]),
        ],
        "IdealOpAmp" | "OpAmp" => {
            let mut out = vec![
                outline(&[(-20.0, 20.0), (-20.0, -20.0), (20.0, 0.0)]),
                // Plus at the non-inverting input, minus at the other.
                line(&[(-17.0, -10.0), (-11.0, -10.0)]),
                line(&[(-14.0, -7.0), (-14.0, -13.0)]),
                line(&[(-17.0, 10.0), (-11.0, 10.0)]),
            ];
            if symbol.kind == "OpAmp" {
                out.push(line(&[(0.0, 20.0), (0.0, 10.0)]));
                out.push(line(&[(0.0, -20.0), (0.0, -10.0)]));
            }
            out
        }
        "BipolarJunctionTransistor" => {
            // The emitter carries the arrow: at the bottom for an NPN, at
            // the top (pointing in) for a PNP.
            let pnp = attr("Type") == Some("PNP");
            let mut out = vec![
                circle((0.0, 0.0), 20.0),
                line(&[(-20.0, 0.0), (-5.0, 0.0)]),
                line(&[(-5.0, 12.0), (-5.0, -12.0)]),
                line(&[(-5.0, 8.0), (10.0, 17.0), (10.0, 20.0)]),
                line(&[(-5.0, -8.0), (10.0, -17.0), (10.0, -20.0)]),
            ];
            out.push(if pnp {
                arrow((10.0, 17.0), (-5.0, 8.0))
            } else {
                arrow((-5.0, -8.0), (10.0, -17.0))
            });
            out
        }
        "JunctionFieldEffectTransistor" => {
            let p = attr("Type") == Some("P");
            vec![
                circle((0.0, 0.0), 20.0),
                line(&[(0.0, 13.0), (0.0, -13.0)]),
                line(&[(10.0, 20.0), (10.0, 10.0), (0.0, 10.0)]),
                line(&[(10.0, -20.0), (10.0, -10.0), (0.0, -10.0)]),
                line(&[(-20.0, 0.0), (0.0, 0.0)]),
                if p {
                    arrow((0.0, 0.0), (-9.0, 0.0))
                } else {
                    arrow((-20.0, 0.0), (0.0, 0.0))
                },
            ]
        }
        "Triode" => {
            let mut out = vec![
                circle((0.0, 0.0), 20.0),
                line(&[(0.0, 20.0), (0.0, 5.0)]),
                line(&[(-10.0, 5.0), (10.0, 5.0)]),
                line(&[(-20.0, 0.0), (-12.0, 0.0)]),
                line(&[
                    (-10.0, -20.0),
                    (-10.0, -7.0),
                    (-8.0, -5.0),
                    (8.0, -5.0),
                    (10.0, -7.0),
                ]),
            ];
            out.extend(dashes(-12.0, 12.0, 0.0));
            out
        }
        "Pentode" => {
            let mut out = vec![
                circle((0.0, 0.0), 25.0),
                line(&[(0.0, 25.0), (0.0, 10.0)]),
                line(&[(-10.0, 10.0), (10.0, 10.0)]),
                line(&[(-20.0, -5.0), (-12.0, -5.0)]),
                line(&[(20.0, 0.0), (12.0, 0.0)]),
                line(&[
                    (-10.0, -25.0),
                    (-10.0, -12.0),
                    (-8.0, -10.0),
                    (8.0, -10.0),
                    (10.0, -12.0),
                ]),
            ];
            out.extend(dashes(-12.0, 12.0, -5.0));
            out.extend(dashes(-12.0, 12.0, 0.0));
            out
        }
        "Transformer" | "CenterTapTransformer" => {
            let mut out = vec![
                coil(-10.0, 20.0, -20.0, 1.0),
                coil(10.0, 20.0, -20.0, -1.0),
                line(&[(-1.5, 18.0), (-1.5, -18.0)]),
                line(&[(1.5, 18.0), (1.5, -18.0)]),
            ];
            if symbol.kind == "CenterTapTransformer" {
                out.push(circle((10.0, 0.0), 1.5));
            }
            out
        }
        "SPDT" | "SP3T" => {
            let throws: &[f32] = if symbol.kind == "SPDT" {
                &[-10.0, 10.0]
            } else {
                &[-20.0, 0.0, 20.0]
            };
            let position = attr("Position")
                .and_then(|p| p.parse::<usize>().ok())
                .unwrap_or(0);
            let mut out = vec![
                line(&[(0.0, -20.0), (0.0, -12.0)]),
                circle((0.0, -12.0), 2.0),
            ];
            for (i, &x) in throws.iter().enumerate() {
                out.push(line(&[(x, 20.0), (x, 12.0)]));
                out.push(circle((x, 12.0), 2.0));
                if i == position {
                    out.push(line(&[(0.0, -12.0), (x, 12.0)]));
                }
            }
            out
        }
        "Label" => Vec::new(),
        _ => vec![outline(&[
            (-15.0, 15.0),
            (15.0, 15.0),
            (15.0, -15.0),
            (-15.0, -15.0),
        ])],
    }
}

/// The text a symbol shows next to its name: its value, briefly.
pub fn caption(symbol: &Symbol) -> Option<String> {
    let attr = |key: &str| symbol.attrs.get(key).cloned();
    match symbol.kind.as_str() {
        "Resistor" | "VariableResistor" | "Potentiometer" => attr("Resistance"),
        "Capacitor" => attr("Capacitance"),
        "Inductor" => attr("Inductance"),
        "Rail" | "VoltageSource" => attr("Voltage"),
        "NamedWire" => attr("WireName"),
        "Label" => attr("Text"),
        "Transformer" | "CenterTapTransformer" => attr("Turns"),
        _ => attr("PartNumber").filter(|p| !p.is_empty()),
    }
}
