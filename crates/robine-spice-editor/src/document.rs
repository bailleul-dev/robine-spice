//! The schematic being edited, with its selection and its history. Nothing
//! here knows about windows or audio, so every editing operation can be
//! tested as it is.

use crate::board::elbow;
use robine_spice_schematic::{Element, Point, Schematic, Symbol};

/// Steps of history kept for undo.
const HISTORY: usize = 100;

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub schematic: Schematic,
    /// Indices of the picked elements, in ascending order.
    pub selected: Vec<usize>,
    undo: Vec<Schematic>,
    redo: Vec<Schematic>,
}

impl Document {
    pub fn new(schematic: Schematic) -> Document {
        Document {
            schematic,
            ..Document::default()
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The picked component, when exactly one element is picked and it is
    /// one.
    pub fn selected_symbol(&self) -> Option<&Symbol> {
        let [index] = self.selected[..] else {
            return None;
        };
        match self.schematic.elements.get(index)? {
            Element::Symbol(symbol) => Some(symbol),
            Element::Wire(..) => None,
        }
    }

    /// Pick these elements and no others.
    pub fn select(&mut self, indices: impl IntoIterator<Item = usize>) {
        self.selected = indices
            .into_iter()
            .filter(|&i| i < self.schematic.elements.len())
            .collect();
        self.selected.sort_unstable();
        self.selected.dedup();
    }

    /// Add an element to the picked ones, or take it out.
    pub fn toggle(&mut self, index: usize) {
        match self.selected.binary_search(&index) {
            Ok(at) => {
                self.selected.remove(at);
            }
            Err(_) => self.select(self.selected.clone().into_iter().chain([index])),
        }
    }

    pub fn select_all(&mut self) {
        self.select(0..self.schematic.elements.len());
    }

    /// The grid point the picked elements turn and mirror around: the
    /// middle of the box around their anchors.
    fn centre(&self) -> Point {
        let anchors = self
            .selected
            .iter()
            .flat_map(|&i| match &self.schematic.elements[i] {
                Element::Symbol(symbol) => vec![symbol.position],
                Element::Wire(a, b) => vec![*a, *b],
            });
        let (mut low, mut high) = ((i32::MAX, i32::MAX), (i32::MIN, i32::MIN));
        for p in anchors {
            low = (low.0.min(p.0), low.1.min(p.1));
            high = (high.0.max(p.0), high.1.max(p.1));
        }
        // On the grid, so that what turns around it stays on the grid.
        let middle = |a: i32, b: i32| ((a + b) as f32 / 20.0).round() as i32 * 10;
        (middle(low.0, high.0), middle(low.1, high.1))
    }

    fn remember(&mut self) {
        self.undo.push(self.schematic.clone());
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Apply a change that can be undone. Returns whether anything changed.
    fn edit(&mut self, change: impl FnOnce(&mut Schematic)) -> bool {
        let before = self.schematic.clone();
        change(&mut self.schematic);
        if self.schematic == before {
            return false;
        }
        self.undo.push(before);
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// Put another schematic in place of this one (open, new).
    pub fn replace(&mut self, schematic: Schematic) {
        self.remember();
        self.schematic = schematic;
        self.selected.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo
            .push(std::mem::replace(&mut self.schematic, previous));
        self.selected.clear();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.schematic, next));
        self.selected.clear();
        true
    }

    /// Drop a new component, turned by `turn` quarter turns, and pick it.
    pub fn place(&mut self, kind: &str, at: Point, turn: i32) -> bool {
        let changed = self.edit(|s| {
            if let Some(mut symbol) = Symbol::new(kind, at, s) {
                symbol.rotation = turn;
                s.elements.push(Element::Symbol(symbol));
            }
        });
        if changed {
            self.selected = vec![self.schematic.elements.len() - 1];
        }
        changed
    }

    /// Draw a wire: straight, or along x then along y.
    pub fn wire(&mut self, from: Point, to: Point) -> bool {
        self.edit(|s| {
            let corner = elbow(from, to);
            for (a, b) in [(from, corner), (corner, to)] {
                if a != b {
                    s.elements.push(Element::Wire(a, b));
                }
            }
        })
    }

    /// Move the picked elements.
    pub fn move_by(&mut self, by: Point) -> bool {
        let picked = self.selected.clone();
        self.edit(|s| {
            for index in picked {
                match &mut s.elements[index] {
                    Element::Symbol(symbol) => {
                        symbol.position = (symbol.position.0 + by.0, symbol.position.1 + by.1);
                    }
                    Element::Wire(a, b) => {
                        *a = (a.0 + by.0, a.1 + by.1);
                        *b = (b.0 + by.0, b.1 + by.1);
                    }
                }
            }
        })
    }

    /// Turn what is picked a quarter turn: one component on itself, several
    /// elements together around their middle.
    pub fn rotate(&mut self) -> bool {
        let (picked, group) = (self.selected.clone(), self.selected.len() > 1);
        let centre = if group { self.centre() } else { (0, 0) };
        // The way a component's own quarter turn goes.
        let turn = |p: Point| (centre.0 - (p.1 - centre.1), centre.1 + (p.0 - centre.0));
        self.edit(|s| {
            for index in picked {
                match &mut s.elements[index] {
                    Element::Symbol(symbol) => {
                        symbol.rotation -= 1;
                        if group {
                            symbol.position = turn(symbol.position);
                        }
                    }
                    Element::Wire(a, b) => {
                        if group {
                            (*a, *b) = (turn(*a), turn(*b));
                        }
                    }
                }
            }
        })
    }

    /// Mirror what is picked: one component across its own axis, several
    /// elements together, top to bottom, across their middle.
    pub fn flip(&mut self) -> bool {
        let (picked, group) = (self.selected.clone(), self.selected.len() > 1);
        let centre = if group { self.centre() } else { (0, 0) };
        let mirror = |p: Point| (p.0, 2 * centre.1 - p.1);
        self.edit(|s| {
            for index in picked {
                match &mut s.elements[index] {
                    Element::Symbol(symbol) => {
                        symbol.flip = !symbol.flip;
                        if group {
                            // Seen in a mirror, a turn goes the other way.
                            symbol.rotation = -symbol.rotation;
                            symbol.position = mirror(symbol.position);
                        }
                    }
                    Element::Wire(a, b) => {
                        if group {
                            (*a, *b) = (mirror(*a), mirror(*b));
                        }
                    }
                }
            }
        })
    }

    /// Remove the picked elements.
    pub fn delete(&mut self) -> bool {
        let picked = std::mem::take(&mut self.selected);
        self.edit(|s| {
            for index in picked.into_iter().rev() {
                s.elements.remove(index);
            }
        })
    }

    /// Change a property of the picked component.
    pub fn set_property(&mut self, key: &str, value: String) -> bool {
        let [index] = self.selected[..] else {
            return false;
        };
        self.edit(|s| {
            if let Some(Element::Symbol(symbol)) = s.elements.get_mut(index) {
                symbol.attrs.set(key, value);
            }
        })
    }

    /// Record where a control stands (`Wipe` of the component of that
    /// name). Turning a knob is not an edit: it leaves the history alone.
    pub fn set_wipe(&mut self, name: &str, value: f32) {
        let wipe = format!("{}", (value * 1000.0).round() / 1000.0);
        for element in &mut self.schematic.elements {
            if let Element::Symbol(symbol) = element {
                if symbol.name() == name && symbol.attrs.contains_key("Wipe") {
                    symbol.attrs.set("Wipe", wipe.clone());
                }
            }
        }
    }

    /// Positions of the schematic's controls as it stores them (`Wipe`), in
    /// the order the circuit numbers them.
    pub fn stored_positions(&self) -> Vec<f32> {
        stored_positions(&self.schematic)
    }
}

/// See [`Document::stored_positions`].
pub fn stored_positions(schematic: &Schematic) -> Vec<f32> {
    schematic
        .symbols()
        .filter(|s| matches!(s.kind.as_str(), "Potentiometer" | "VariableResistor"))
        .map(|s| {
            s.attrs
                .get("Wipe")
                .and_then(|w| w.parse().ok())
                .unwrap_or(0.5)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use robine_spice::Circuit;

    fn builds(document: &Document) -> Result<usize, String> {
        let netlist = document.schematic.to_netlist("test")?;
        let circuit = Circuit::parse(&netlist).map_err(|e| e.to_string())?;
        circuit.build(48_000.0).map_err(|e| e.to_string())?;
        Ok(circuit.controls().len())
    }

    /// Input, a potentiometer as a volume, output: drawn the way a user
    /// would, one click at a time.
    fn volume_pedal() -> Document {
        let mut d = Document::default();
        assert!(d.place("Input", (0, 0), 0));
        assert!(d.place("Ground", (0, 40), 0));
        assert!(d.place("Potentiometer", (110, 0), 0));
        assert!(d.place("Ground", (100, 40), 0));
        assert!(d.place("Speaker", (200, 0), 0));
        assert!(d.place("Ground", (200, 40), 0));
        // Input to the top of the track, wiper to the output, grounds.
        assert!(d.wire((0, -20), (0, -40)));
        assert!(d.wire((0, -40), (100, -40)));
        assert!(d.wire((100, -40), (100, -20)));
        assert!(d.wire((120, 0), (160, 0)));
        assert!(d.wire((160, 0), (160, -40)));
        assert!(d.wire((160, -40), (200, -40)));
        assert!(d.wire((200, -40), (200, -20)));
        for x in [0, 100, 200] {
            assert!(d.wire((x, 20), (x, 40)));
        }
        d
    }

    #[test]
    fn a_circuit_drawn_click_by_click_runs() {
        let d = volume_pedal();
        let netlist = d.schematic.to_netlist("test").unwrap();
        assert!(!netlist.contains("open"), "{netlist}");
        assert_eq!(builds(&d), Ok(1));
        assert_eq!(d.stored_positions(), [0.5]);
    }

    #[test]
    fn every_edit_can_be_undone_and_redone() {
        let mut d = volume_pedal();
        let drawn = d.schematic.clone();
        let steps = d.undo.len();
        assert_eq!(steps, 16);

        // Deleting the wiper's wire breaks the circuit; undoing mends it.
        let wire = d
            .schematic
            .elements
            .iter()
            .position(|e| *e == Element::Wire((120, 0), (160, 0)));
        d.select(wire);
        assert!(d.delete());
        assert!(d.schematic.to_netlist("t").unwrap().contains("open"));
        assert!(d.undo());
        assert_eq!(d.schematic, drawn);
        assert!(d.redo());
        assert_ne!(d.schematic, drawn);
        assert!(d.undo());

        // All the way back to the empty sheet, and forward again.
        while d.undo() {}
        assert!(d.schematic.elements.is_empty() && !d.can_undo());
        // (The last step redone is the deletion.)
        while d.redo() {}
        assert_ne!(d.schematic, drawn);
        assert!(d.undo());
        assert_eq!(d.schematic, drawn);
        // A new edit forgets what was undone.
        assert!(d.place("Resistor", (300, 0), 0));
        assert!(!d.can_redo());
    }

    #[test]
    fn moving_turning_and_editing_a_component() {
        let mut d = Document::default();
        d.place("Resistor", (0, 0), 0);
        let terminals = |d: &Document| d.selected_symbol().unwrap().terminals().unwrap();
        assert_eq!(terminals(&d), [("A", (0, -20)), ("C", (0, 20))]);

        assert!(d.move_by((30, 10)));
        assert_eq!(d.selected_symbol().unwrap().position, (30, 10));
        // A quarter turn lays it flat; four bring it back.
        assert!(d.rotate());
        let flat = terminals(&d);
        assert_eq!(flat[0].1 .1, flat[1].1 .1, "{flat:?}");
        for _ in 0..3 {
            d.rotate();
        }
        assert_eq!(terminals(&d), [("A", (30, -10)), ("C", (30, 30))]);
        assert!(d.flip());
        assert_eq!(terminals(&d), [("A", (30, 30)), ("C", (30, -10))]);

        assert!(d.set_property("Resistance", "4.7 k\u{2126}".to_string()));
        assert_eq!(
            d.selected_symbol()
                .unwrap()
                .attrs
                .get("Resistance")
                .unwrap(),
            "4.7 k\u{2126}"
        );
        // Setting a property to what it is already is not an edit.
        let steps = d.undo.len();
        assert!(!d.set_property("Resistance", "4.7 k\u{2126}".to_string()));
        assert_eq!(d.undo.len(), steps);
        // Nothing picked, nothing to do.
        d.selected.clear();
        assert!(!d.rotate() && !d.flip() && !d.delete() && !d.set_property("Name", "x".into()));
        assert!(!d.move_by((10, 0)));
    }

    #[test]
    fn several_elements_are_picked_and_edited_together() {
        let mut d = volume_pedal();
        let drawn = d.schematic.clone();
        // The potentiometer, its ground and the wire from its wiper.
        let wire = d
            .schematic
            .elements
            .iter()
            .position(|e| *e == Element::Wire((120, 0), (160, 0)))
            .unwrap();
        d.select([wire, 2, 3, 2, 999]);
        assert_eq!(d.selected, [2, 3, wire]);
        // Several picked: no single component to show the properties of.
        assert!(d.selected_symbol().is_none());
        d.toggle(3);
        assert_eq!(d.selected, [2, wire]);
        d.toggle(3);
        assert_eq!(d.selected, [2, 3, wire]);

        // Moved together, in one step of history.
        let steps = d.undo.len();
        assert!(d.move_by((0, 50)));
        assert_eq!(d.undo.len(), steps + 1);
        assert_eq!(
            d.schematic.elements[wire],
            Element::Wire((120, 50), (160, 50))
        );
        let position = |d: &Document, index: usize| match &d.schematic.elements[index] {
            Element::Symbol(symbol) => symbol.position,
            Element::Wire(..) => panic!("a wire"),
        };
        assert_eq!((position(&d, 2), position(&d, 3)), ((110, 50), (100, 90)));
        assert!(d.undo());
        assert_eq!(d.schematic, drawn);

        // Four quarter turns of a group bring it back where it was, and it
        // stays on the grid on the way.
        d.select([wire, 2, 3]);
        assert!(d.rotate());
        assert_ne!(d.schematic, drawn);
        let on_grid = |d: &Document| {
            d.schematic.elements.iter().all(|e| match e {
                Element::Symbol(s) => s.position.0 % 10 == 0 && s.position.1 % 10 == 0,
                Element::Wire(a, b) => [a.0, a.1, b.0, b.1].iter().all(|v| v % 10 == 0),
            })
        };
        assert!(on_grid(&d));
        // The wire was level; turned, it stands.
        let Element::Wire(a, b) = d.schematic.elements[wire] else {
            panic!("not a wire");
        };
        assert_eq!(a.0, b.0);
        for _ in 0..3 {
            assert!(d.rotate());
        }
        let turns = |d: &Document| -> Vec<i32> {
            d.schematic
                .symbols()
                .map(|s| s.rotation.rem_euclid(4))
                .collect()
        };
        let before = turns(&Document::new(drawn.clone()));
        assert_eq!(turns(&d), before);
        let places = |s: &Schematic| -> Vec<Element> {
            s.elements
                .iter()
                .map(|e| match e {
                    Element::Symbol(symbol) => Element::Wire(symbol.position, symbol.position),
                    wire => wire.clone(),
                })
                .collect()
        };
        assert_eq!(places(&d.schematic), places(&drawn));

        // Mirrored twice, a group is back as it was; the terminals of what
        // it holds are mirrored with it.
        let terminals = |d: &Document| d.schematic.symbols().nth(2).unwrap().terminals().unwrap();
        let (upright, centre) = (terminals(&d), d.centre());
        assert!(d.flip());
        for (was, is) in upright.iter().zip(terminals(&d)) {
            assert_eq!(is.1, (was.1 .0, 2 * centre.1 - was.1 .1), "{}", was.0);
        }
        assert!(d.flip());
        assert_eq!(terminals(&d), upright);

        // Deleted together, and back together.
        let count = d.schematic.elements.len();
        assert!(d.delete());
        assert_eq!(d.schematic.elements.len(), count - 3);
        assert!(d.selected.is_empty());
        assert!(d.undo());
        assert_eq!(d.schematic.elements.len(), count);

        d.select_all();
        assert_eq!(d.selected.len(), count);
    }

    #[test]
    fn wires_are_straight_or_bent_once() {
        let mut d = Document::default();
        assert!(d.wire((0, 0), (40, 0)));
        assert_eq!(d.schematic.elements, [Element::Wire((0, 0), (40, 0))]);
        assert!(d.wire((0, 0), (40, 30)));
        assert_eq!(
            d.schematic.elements[1..],
            [
                Element::Wire((0, 0), (40, 0)),
                Element::Wire((40, 0), (40, 30))
            ]
        );
        assert!(!d.wire((5, 5), (5, 5)));
    }

    #[test]
    fn a_knob_is_recorded_without_touching_the_history() {
        let mut d = volume_pedal();
        let steps = d.undo.len();
        d.set_wipe("Pot1", 0.8004);
        assert_eq!(d.stored_positions(), [0.8]);
        assert_eq!(d.undo.len(), steps);
        // The position is in the file that gets saved.
        let saved = Schematic::parse(&d.schematic.to_xml()).unwrap();
        assert_eq!(stored_positions(&saved), [0.8]);
    }

    #[test]
    fn replacing_the_schematic_can_be_undone() {
        let mut d = volume_pedal();
        let drawn = d.schematic.clone();
        d.select([2]);
        d.replace(Schematic::default());
        assert!(d.schematic.elements.is_empty() && d.selected.is_empty());
        assert!(d.undo());
        assert_eq!(d.schematic, drawn);
    }
}
