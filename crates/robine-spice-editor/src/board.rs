//! The drawing surface: the schematic, and what the mouse and the keyboard
//! do to it.

use nice_plug_iced::iced::{
    self, keyboard,
    keyboard::key::Named,
    mouse,
    widget::canvas::{self, Action, Frame, Geometry, Path, Stroke, Text},
    Color, Event, Point, Rectangle, Renderer, Theme, Vector,
};
use robine_spice_schematic::{shape, Element, Point as Grid, Schematic, Symbol};

/// Symbols and wire ends sit on multiples of this.
const SNAP: i32 = 10;
/// How close, in screen pixels, a click must be to a wire to pick it.
const REACH: f32 = 5.0;

const BACKGROUND: Color = Color::from_rgb(0.10, 0.11, 0.13);
const DOT: Color = Color::from_rgb(0.22, 0.24, 0.28);
const INK: Color = Color::from_rgb(0.86, 0.87, 0.90);
const WIRE: Color = Color::from_rgb(0.35, 0.78, 0.62);
const PICKED: Color = Color::from_rgb(1.0, 0.72, 0.25);
const OPEN: Color = Color::from_rgb(0.95, 0.35, 0.35);
const FAINT: Color = Color::from_rgb(0.55, 0.57, 0.62);

/// What a click on the board does.
#[derive(Debug, Clone, PartialEq)]
pub enum Tool {
    /// Pick, move.
    Select,
    /// Draw wires.
    Wire,
    /// Drop a new component of this kind.
    Place(String),
}

/// What the board asks of the editor.
#[derive(Debug, Clone)]
pub enum BoardMessage {
    /// Pick these elements and no others.
    Select(Vec<usize>),
    /// Add an element to the picked ones, or take it out.
    Toggle(usize),
    SelectAll,
    /// Move the picked elements.
    MoveBy(Grid),
    Wire(Grid, Grid),
    Place(Grid),
    Pan(Vector),
    Zoom {
        factor: f32,
        around: Point,
    },
    Delete,
    Rotate,
    Flip,
    Cancel,
    Pick(Tool),
    Undo,
    Redo,
}

/// The board as the editor describes it for one frame.
pub struct Board<'a> {
    pub schematic: &'a Schematic,
    pub selected: &'a [usize],
    pub tool: &'a Tool,
    /// Offset of the schematic's origin, in schematic units.
    pub pan: Vector,
    /// Screen pixels per schematic unit.
    pub zoom: f32,
    /// Quarter turns of the component about to be placed.
    pub turn: i32,
}

#[derive(Debug, Clone, Copy, Default)]
enum Drag {
    #[default]
    None,
    Pan {
        last: Point,
    },
    Move {
        from: Grid,
        to: Grid,
    },
    /// A box being drawn around what to pick, in screen points.
    Band {
        from: Point,
        to: Point,
    },
    Wire {
        from: Grid,
        to: Grid,
    },
}

/// What the board remembers between events.
#[derive(Debug, Default)]
pub struct Interaction {
    cursor: Option<Point>,
    drag: Drag,
    modifiers: keyboard::Modifiers,
}

fn snap(v: f32) -> i32 {
    (v / SNAP as f32).round() as i32 * SNAP
}

/// A point of a symbol's frame on the schematic, without rounding
/// (`Symbol::global` in floating point).
fn place(symbol: &Symbol, local: shape::Local) -> (f32, f32) {
    let quarter = |turns: i32| [1.0f32, 0.0, -1.0, 0.0][turns.rem_euclid(4) as usize];
    let (x, y) = (local.0, if symbol.flip { local.1 } else { -local.1 });
    let (cos, sin) = (quarter(symbol.rotation), quarter(symbol.rotation - 1));
    (
        x * cos + y * sin + symbol.position.0 as f32,
        y * cos - x * sin + symbol.position.1 as f32,
    )
}

/// The box a symbol occupies on the schematic: `(left, top, right, bottom)`.
fn extent(symbol: &Symbol) -> (f32, f32, f32, f32) {
    let mut points: Vec<(f32, f32)> = Vec::new();
    for stroke in shape::strokes(symbol) {
        match stroke {
            shape::Stroke::Line { points: line, .. } => {
                points.extend(line.iter().map(|&p| place(symbol, p)));
            }
            shape::Stroke::Circle { centre, radius } => {
                let c = place(symbol, centre);
                points.push((c.0 - radius, c.1 - radius));
                points.push((c.0 + radius, c.1 + radius));
            }
        }
    }
    if let Ok(terminals) = symbol.terminals() {
        points.extend(terminals.iter().map(|t| (t.1 .0 as f32, t.1 .1 as f32)));
    }
    if points.is_empty() {
        // A label: a box around its anchor.
        let (x, y) = (symbol.position.0 as f32, symbol.position.1 as f32);
        return (x - 10.0, y - 10.0, x + 60.0, y + 10.0);
    }
    points
        .iter()
        .fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |b, p| {
            (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
        })
}

fn distance_to_segment(p: (f32, f32), a: Grid, b: Grid) -> f32 {
    let (ax, ay, bx, by) = (a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32);
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (((p.0 - ax) * dx + (p.1 - ay) * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((p.0 - ax - t * dx).powi(2) + (p.1 - ay - t * dy).powi(2)).sqrt()
}

/// Whether a point lies on one of the schematic's wires.
fn wired(schematic: &Schematic, p: Grid) -> bool {
    schematic.wires().any(|(a, b)| {
        let within = |v: i32, lo: i32, hi: i32| v >= lo.min(hi) && v <= lo.max(hi);
        within(p.0, a.0, b.0)
            && within(p.1, a.1, b.1)
            && (b.0 - a.0) * (p.1 - a.1) == (p.0 - a.0) * (b.1 - a.1)
    })
}

/// The corner of the two-segment wire drawn from `from` to `to`: along x
/// first, then along y.
pub fn elbow(from: Grid, to: Grid) -> Grid {
    (to.0, from.1)
}

impl Board<'_> {
    fn to_world(&self, screen: Point) -> (f32, f32) {
        (
            screen.x / self.zoom - self.pan.x,
            screen.y / self.zoom - self.pan.y,
        )
    }

    fn to_screen(&self, world: (f32, f32)) -> Point {
        Point::new(
            (world.0 + self.pan.x) * self.zoom,
            (world.1 + self.pan.y) * self.zoom,
        )
    }

    fn grid(&self, screen: Point) -> Grid {
        let world = self.to_world(screen);
        (snap(world.0), snap(world.1))
    }

    /// The element under a screen point, symbols before wires, the topmost
    /// (last drawn) first.
    fn hit(&self, screen: Point) -> Option<usize> {
        let world = self.to_world(screen);
        let reach = REACH / self.zoom;
        let elements = self.schematic.elements.iter().enumerate().rev();
        let symbol = elements.clone().find_map(|(i, e)| match e {
            Element::Symbol(s) => {
                let (l, t, r, b) = extent(s);
                (world.0 >= l - reach
                    && world.0 <= r + reach
                    && world.1 >= t - reach
                    && world.1 <= b + reach)
                    .then_some(i)
            }
            Element::Wire(..) => None,
        });
        symbol.or_else(|| {
            elements.clone().find_map(|(i, e)| match e {
                Element::Wire(a, b) => (distance_to_segment(world, *a, *b) <= reach).then_some(i),
                Element::Symbol(_) => None,
            })
        })
    }

    /// The elements that lie whole inside the box between two screen points.
    fn within(&self, a: Point, b: Point) -> Vec<usize> {
        let (a, b) = (self.to_world(a), self.to_world(b));
        let (left, right) = (a.0.min(b.0), a.0.max(b.0));
        let (top, bottom) = (a.1.min(b.1), a.1.max(b.1));
        let inside = |x: f32, y: f32| x >= left && x <= right && y >= top && y <= bottom;
        self.schematic
            .elements
            .iter()
            .enumerate()
            .filter(|(_, element)| match element {
                Element::Symbol(symbol) => {
                    let (l, t, r, b) = extent(symbol);
                    inside(l, t) && inside(r, b)
                }
                Element::Wire(a, b) => {
                    inside(a.0 as f32, a.1 as f32) && inside(b.0 as f32, b.1 as f32)
                }
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn draw_symbol(&self, frame: &mut Frame, symbol: &Symbol, color: Color, labels: bool) {
        let stroke = Stroke::default().with_color(color).with_width(1.4);
        for part in shape::strokes(symbol) {
            let path = match part {
                shape::Stroke::Line { points, closed } => Path::new(|b| {
                    for (k, &p) in points.iter().enumerate() {
                        let at = self.to_screen(place(symbol, p));
                        if k == 0 {
                            b.move_to(at);
                        } else {
                            b.line_to(at);
                        }
                    }
                    if closed {
                        b.close();
                    }
                }),
                shape::Stroke::Circle { centre, radius } => {
                    Path::circle(self.to_screen(place(symbol, centre)), radius * self.zoom)
                }
            };
            frame.stroke(&path, stroke);
        }
        if let Ok(terminals) = symbol.terminals() {
            for (_, at) in terminals {
                let open = labels && !wired(self.schematic, at);
                let dot = Path::circle(
                    self.to_screen((at.0 as f32, at.1 as f32)),
                    if open { 3.0 } else { 2.0 },
                );
                frame.fill(&dot, if open { OPEN } else { color });
            }
        }
        if !labels {
            return;
        }
        let (_, top, right, bottom) = extent(symbol);
        let size = (11.0 * self.zoom).clamp(8.0, 18.0);
        let mut write = |content: String, line: f32, color: Color| {
            frame.fill_text(Text {
                content,
                position: self.to_screen((right + 4.0, (top + bottom) / 2.0 - 12.0 + line * 12.0)),
                color,
                size: size.into(),
                ..Text::default()
            });
        };
        if symbol.kind == "Label" {
            let anchor = self.to_screen((symbol.position.0 as f32, symbol.position.1 as f32));
            frame.fill_text(Text {
                content: shape::caption(symbol).unwrap_or_default(),
                position: anchor,
                color,
                size: (size * 1.4).into(),
                ..Text::default()
            });
            return;
        }
        let named = !matches!(symbol.kind.as_str(), "Ground" | "NamedWire");
        if named {
            write(symbol.name().to_string(), 0.0, color);
        }
        if let Some(caption) = shape::caption(symbol) {
            write(caption, if named { 1.0 } else { 0.5 }, FAINT);
        }
    }
}

impl canvas::Program<BoardMessage> for Board<'_> {
    type State = Interaction;

    fn update(
        &self,
        state: &mut Interaction,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<BoardMessage>> {
        let over = cursor.position_in(bounds);
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                // Dragging goes on outside the board.
                let at = cursor
                    .position()
                    .map(|p| Point::new(p.x - bounds.x, p.y - bounds.y));
                state.cursor = over;
                let at = at?;
                match &mut state.drag {
                    Drag::Pan { last } => {
                        let by =
                            Vector::new((at.x - last.x) / self.zoom, (at.y - last.y) / self.zoom);
                        *last = at;
                        Some(Action::publish(BoardMessage::Pan(by)).and_capture())
                    }
                    Drag::Move { to, .. } | Drag::Wire { to, .. } => {
                        *to = self.grid(at);
                        Some(Action::request_redraw().and_capture())
                    }
                    Drag::Band { to, .. } => {
                        *to = at;
                        Some(Action::request_redraw().and_capture())
                    }
                    Drag::None => matches!(self.tool, Tool::Place(_) | Tool::Wire)
                        .then(Action::request_redraw),
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                let at = over?;
                match (button, self.tool) {
                    // With Alt held, the left button moves the view, for
                    // pointers that have no other button.
                    (mouse::Button::Left, Tool::Select) if state.modifiers.alt() => {
                        state.drag = Drag::Pan { last: at };
                        Some(Action::capture())
                    }
                    (mouse::Button::Left, Tool::Select) => match self.hit(at) {
                        // Shift adds to what is picked, or takes away.
                        Some(index) if state.modifiers.shift() => {
                            Some(Action::publish(BoardMessage::Toggle(index)).and_capture())
                        }
                        Some(index) => {
                            state.drag = Drag::Move {
                                from: self.grid(at),
                                to: self.grid(at),
                            };
                            // One of several picked elements takes the
                            // others along; any other is picked alone.
                            if self.selected.contains(&index) {
                                Some(Action::capture())
                            } else {
                                Some(
                                    Action::publish(BoardMessage::Select(vec![index]))
                                        .and_capture(),
                                )
                            }
                        }
                        // Dragging the background draws a box around what
                        // to pick.
                        None => {
                            state.drag = Drag::Band { from: at, to: at };
                            Some(Action::publish(BoardMessage::Select(Vec::new())).and_capture())
                        }
                    },
                    (mouse::Button::Left, Tool::Wire) => {
                        let from = self.grid(at);
                        state.drag = Drag::Wire { from, to: from };
                        Some(Action::capture())
                    }
                    (mouse::Button::Left, Tool::Place(_)) => {
                        Some(Action::publish(BoardMessage::Place(self.grid(at))).and_capture())
                    }
                    (mouse::Button::Right | mouse::Button::Middle, _) => {
                        state.drag = Drag::Pan { last: at };
                        Some(Action::capture())
                    }
                    _ => None,
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(_)) => {
                match std::mem::take(&mut state.drag) {
                    Drag::Move { from, to } if from != to => Some(Action::publish(
                        BoardMessage::MoveBy((to.0 - from.0, to.1 - from.1)),
                    )),
                    Drag::Band { from, to } => {
                        Some(Action::publish(BoardMessage::Select(self.within(from, to))))
                    }
                    Drag::Wire { from, to } if from != to => {
                        Some(Action::publish(BoardMessage::Wire(from, to)))
                    }
                    Drag::None => None,
                    _ => Some(Action::request_redraw()),
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let around = over?;
                let steps = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 40.0,
                };
                Some(
                    Action::publish(BoardMessage::Zoom {
                        factor: (steps * 0.15).exp(),
                        around,
                    })
                    .and_capture(),
                )
            }
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.modifiers = *modifiers;
                None
            }
            // Keys act on the board only while the pointer is over it, so
            // that typing in a field does not rotate a transistor.
            Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                over?;
                let message = match key.as_ref() {
                    keyboard::Key::Named(Named::Delete | Named::Backspace) => BoardMessage::Delete,
                    keyboard::Key::Named(Named::Escape) => BoardMessage::Cancel,
                    keyboard::Key::Character("z") if modifiers.command() && modifiers.shift() => {
                        BoardMessage::Redo
                    }
                    keyboard::Key::Character("z") if modifiers.command() => BoardMessage::Undo,
                    keyboard::Key::Character("a") if modifiers.command() => BoardMessage::SelectAll,
                    keyboard::Key::Character("r") => BoardMessage::Rotate,
                    keyboard::Key::Character("f") => BoardMessage::Flip,
                    keyboard::Key::Character("w") => BoardMessage::Pick(Tool::Wire),
                    keyboard::Key::Character("s") => BoardMessage::Pick(Tool::Select),
                    _ => return None,
                };
                Some(Action::publish(message).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        state: &Interaction,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), BACKGROUND);

        // Grid dots every two snaps, unless they would crowd the view.
        let pitch = 2.0 * SNAP as f32;
        if pitch * self.zoom >= 9.0 {
            let (left, top) = self.to_world(Point::ORIGIN);
            let (right, bottom) = self.to_world(Point::new(bounds.width, bounds.height));
            let mut y = (top / pitch).floor() * pitch;
            while y <= bottom {
                let mut x = (left / pitch).floor() * pitch;
                while x <= right {
                    let at = self.to_screen((x, y));
                    frame.fill_rectangle(
                        Point::new(at.x - 0.5, at.y - 0.5),
                        iced::Size::new(1.0, 1.0),
                        DOT,
                    );
                    x += pitch;
                }
                y += pitch;
            }
        }

        let moved = |index: usize| match state.drag {
            Drag::Move { from, to } if self.selected.contains(&index) => {
                (to.0 - from.0, to.1 - from.1)
            }
            _ => (0, 0),
        };
        let line = |frame: &mut Frame, a: Grid, b: Grid, color: Color, width: f32| {
            frame.stroke(
                &Path::line(
                    self.to_screen((a.0 as f32, a.1 as f32)),
                    self.to_screen((b.0 as f32, b.1 as f32)),
                ),
                Stroke::default().with_color(color).with_width(width),
            );
        };

        for (index, element) in self.schematic.elements.iter().enumerate() {
            let picked = self.selected.contains(&index);
            let by = moved(index);
            match element {
                Element::Wire(a, b) => line(
                    &mut frame,
                    (a.0 + by.0, a.1 + by.1),
                    (b.0 + by.0, b.1 + by.1),
                    if picked { PICKED } else { WIRE },
                    if picked { 2.4 } else { 1.6 },
                ),
                Element::Symbol(symbol) => {
                    let color = if picked { PICKED } else { INK };
                    if by == (0, 0) {
                        self.draw_symbol(&mut frame, symbol, color, true);
                    } else {
                        let mut shifted = symbol.clone();
                        shifted.position = (symbol.position.0 + by.0, symbol.position.1 + by.1);
                        self.draw_symbol(&mut frame, &shifted, color, true);
                    }
                }
            }
        }

        // What is being drawn or about to be dropped.
        if let Drag::Band { from, to } = state.drag {
            let band = Path::rectangle(
                Point::new(from.x.min(to.x), from.y.min(to.y)),
                iced::Size::new((to.x - from.x).abs(), (to.y - from.y).abs()),
            );
            frame.fill(&band, Color { a: 0.08, ..PICKED });
            frame.stroke(&band, Stroke::default().with_color(PICKED).with_width(1.0));
        }
        if let Drag::Wire { from, to } = state.drag {
            let corner = elbow(from, to);
            line(&mut frame, from, corner, PICKED, 1.6);
            line(&mut frame, corner, to, PICKED, 1.6);
        }
        if let (Tool::Place(kind), Some(at)) = (self.tool, state.cursor) {
            if let Some(mut ghost) = Symbol::new(kind, self.grid(at), self.schematic) {
                ghost.rotation = self.turn;
                self.draw_symbol(&mut frame, &ghost, FAINT, false);
            }
        }
        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Interaction,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if !cursor.is_over(bounds) {
            return mouse::Interaction::default();
        }
        match (state.drag, self.tool) {
            (Drag::Pan { .. } | Drag::Move { .. }, _) => mouse::Interaction::Grabbing,
            (Drag::Band { .. }, _) => mouse::Interaction::Crosshair,
            (_, Tool::Wire | Tool::Place(_)) => mouse::Interaction::Crosshair,
            _ => mouse::Interaction::default(),
        }
    }
}

/// The oscilloscope: the last stretch of output.
pub struct Scope<'a> {
    pub samples: &'a [f32],
}

impl<Message> canvas::Program<Message> for Scope<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), BACKGROUND);
        let middle = bounds.height / 2.0;
        frame.stroke(
            &Path::line(Point::new(0.0, middle), Point::new(bounds.width, middle)),
            Stroke::default().with_color(DOT).with_width(1.0),
        );
        if self.samples.len() > 1 {
            // Scaled to the largest sample, with a floor so that silence
            // is a flat line and not amplified noise.
            let peak = self.samples.iter().fold(0.02f32, |m, v| m.max(v.abs()));
            let path = Path::new(|b| {
                for (k, &v) in self.samples.iter().enumerate() {
                    let x = bounds.width * k as f32 / (self.samples.len() - 1) as f32;
                    let y = middle - 0.9 * middle * v / peak;
                    if k == 0 {
                        b.move_to(Point::new(x, y));
                    } else {
                        b.line_to(Point::new(x, y));
                    }
                }
            });
            frame.stroke(&path, Stroke::default().with_color(WIRE).with_width(1.2));
        }
        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board<'a>(schematic: &'a Schematic, tool: &'a Tool, pan: Vector, zoom: f32) -> Board<'a> {
        Board {
            schematic,
            selected: &[],
            tool,
            pan,
            zoom,
            turn: 0,
        }
    }

    fn sample() -> Schematic {
        let mut schematic = Schematic::default();
        let resistor = Symbol::new("Resistor", (100, 100), &schematic).unwrap();
        schematic.elements.push(Element::Symbol(resistor));
        schematic
            .elements
            .push(Element::Wire((100, 120), (200, 120)));
        schematic
    }

    #[test]
    fn the_view_maps_there_and_back() {
        let schematic = Schematic::default();
        let b = board(&schematic, &Tool::Select, Vector::new(35.0, -20.0), 1.7);
        for world in [(0.0, 0.0), (123.0, -45.0), (-300.0, 800.0)] {
            let back = b.to_world(b.to_screen(world));
            assert!((back.0 - world.0).abs() < 1e-3 && (back.1 - world.1).abs() < 1e-3);
        }
        // Clicks land on the grid whatever the zoom.
        assert_eq!(b.grid(b.to_screen((103.0, 96.0))), (100, 100));
        assert_eq!(b.grid(b.to_screen((-14.0, 5.1))), (-10, 10));
    }

    #[test]
    fn clicks_pick_what_is_under_them() {
        let schematic = sample();
        for zoom in [0.5, 1.0, 3.0] {
            let b = board(&schematic, &Tool::Select, Vector::new(40.0, 10.0), zoom);
            let at = |x: f32, y: f32| b.hit(b.to_screen((x, y)));
            // On the resistor's body, on its terminal, on the wire, nowhere.
            assert_eq!(at(100.0, 100.0), Some(0), "zoom {zoom}");
            assert_eq!(at(100.0, 82.0), Some(0), "zoom {zoom}");
            assert_eq!(at(160.0, 121.0), Some(1), "zoom {zoom}");
            assert_eq!(at(160.0, 150.0), None, "zoom {zoom}");
            assert_eq!(at(300.0, 100.0), None, "zoom {zoom}");
        }
    }

    #[test]
    fn a_box_picks_what_lies_whole_inside_it() {
        let schematic = sample();
        for zoom in [0.5, 2.0] {
            let b = board(&schematic, &Tool::Select, Vector::new(40.0, 10.0), zoom);
            let band = |a: (f32, f32), c: (f32, f32)| b.within(b.to_screen(a), b.to_screen(c));
            // Around everything, drawn from either corner.
            assert_eq!(band((60.0, 60.0), (220.0, 140.0)), [0, 1], "zoom {zoom}");
            assert_eq!(band((220.0, 140.0), (60.0, 60.0)), [0, 1], "zoom {zoom}");
            // Around the resistor only: the wire sticks out.
            assert_eq!(band((60.0, 60.0), (150.0, 140.0)), [0], "zoom {zoom}");
            // Across the middle of the resistor: nothing is whole inside.
            assert!(band((60.0, 95.0), (150.0, 105.0)).is_empty(), "zoom {zoom}");
        }
    }

    #[test]
    fn terminals_know_whether_a_wire_reaches_them() {
        let schematic = sample();
        // The resistor's lower terminal is on the wire, the upper one is not.
        assert!(wired(&schematic, (100, 120)));
        assert!(wired(&schematic, (150, 120)));
        assert!(!wired(&schematic, (100, 80)));
        assert!(!wired(&schematic, (210, 120)));
    }

    #[test]
    fn symbols_are_drawn_where_their_terminals_are() {
        // Whatever the turn and the flip, the floating-point mapping used for
        // drawing agrees with the integer one used for connecting.
        let schematic = Schematic::default();
        for kind in [
            "Resistor",
            "Potentiometer",
            "BipolarJunctionTransistor",
            "Pentode",
        ] {
            for rotation in -3..=3 {
                for flip in [false, true] {
                    let mut symbol = Symbol::new(kind, (30, -70), &schematic).unwrap();
                    (symbol.rotation, symbol.flip) = (rotation, flip);
                    for local in [(0, 20), (-10, -20), (20, 5)] {
                        let exact = symbol.global(local);
                        let drawn = place(&symbol, (local.0 as f32, local.1 as f32));
                        assert_eq!(
                            (drawn.0 as i32, drawn.1 as i32),
                            exact,
                            "{kind} {rotation} {flip}"
                        );
                    }
                }
            }
        }
    }
}
