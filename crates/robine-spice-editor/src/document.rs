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
    /// Index of the picked element, if one is.
    pub selected: Option<usize>,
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

    pub fn selected_symbol(&self) -> Option<&Symbol> {
        match self.schematic.elements.get(self.selected?)? {
            Element::Symbol(symbol) => Some(symbol),
            Element::Wire(..) => None,
        }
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
        self.selected = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo
            .push(std::mem::replace(&mut self.schematic, previous));
        self.selected = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(&mut self.schematic, next));
        self.selected = None;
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
            self.selected = Some(self.schematic.elements.len() - 1);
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

    pub fn move_by(&mut self, index: usize, by: Point) -> bool {
        self.edit(|s| match s.elements.get_mut(index) {
            Some(Element::Symbol(symbol)) => {
                symbol.position = (symbol.position.0 + by.0, symbol.position.1 + by.1);
            }
            Some(Element::Wire(a, b)) => {
                *a = (a.0 + by.0, a.1 + by.1);
                *b = (b.0 + by.0, b.1 + by.1);
            }
            None => {}
        })
    }

    /// Turn the picked component a quarter turn.
    pub fn rotate(&mut self) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        self.edit(|s| {
            if let Some(Element::Symbol(symbol)) = s.elements.get_mut(index) {
                symbol.rotation -= 1;
            }
        })
    }

    /// Mirror the picked component.
    pub fn flip(&mut self) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        self.edit(|s| {
            if let Some(Element::Symbol(symbol)) = s.elements.get_mut(index) {
                symbol.flip = !symbol.flip;
            }
        })
    }

    /// Remove the picked element.
    pub fn delete(&mut self) -> bool {
        let Some(index) = self.selected.take() else {
            return false;
        };
        self.edit(|s| {
            if index < s.elements.len() {
                s.elements.remove(index);
            }
        })
    }

    /// Change a property of the picked component.
    pub fn set_property(&mut self, key: &str, value: String) -> bool {
        let Some(index) = self.selected else {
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
        d.selected = d
            .schematic
            .elements
            .iter()
            .position(|e| *e == Element::Wire((120, 0), (160, 0)));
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

        assert!(d.move_by(0, (30, 10)));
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
        d.selected = None;
        assert!(!d.rotate() && !d.flip() && !d.delete() && !d.set_property("Name", "x".into()));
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
        d.selected = Some(2);
        d.replace(Schematic::default());
        assert!(d.schematic.elements.is_empty() && d.selected.is_none());
        assert!(d.undo());
        assert_eq!(d.schematic, drawn);
    }
}
