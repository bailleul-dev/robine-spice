//! The editor window: toolbar, palette, board, properties, controls, scope.

use crate::board::{elbow, Board, BoardMessage, Scope, Tool};
use crate::shared::{Report, Shared, CONTROLS};
use crate::{EditorParams, RobineSpice, Task};
use nice_plug::editor::dpi::LogicalSize;
use nice_plug::prelude::*;
use nice_plug_iced::{
    application, create_iced_editor,
    iced::{
        self,
        widget::{
            button, canvas, column, container, row, scrollable, slider, text, text_input, Column,
        },
        Element, Fill, PollSubNotifier, Subscription, Theme, Vector,
    },
    IcedEditor, IcedEditorState, IcedNiceContext, IcedNiceSettings, PersistentState,
};
use robine_spice_schematic::{catalog::PALETTE, Element as Drawn, Schematic, Symbol};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub const INITIAL_SIZE: LogicalSize<f32> = LogicalSize::new(1180.0, 760.0);
const MINIMUM_SIZE: LogicalSize<f32> = LogicalSize::new(820.0, 520.0);
/// Output samples shown by the oscilloscope.
const SCOPE_SPAN: usize = 1024;
/// Steps of history kept for undo.
const HISTORY: usize = 100;

/// What outlives the window: the editor can be closed and opened again.
pub struct EditorState {
    params: Arc<EditorParams>,
    shared: Arc<Shared>,
    executor: AsyncExecutor<RobineSpice>,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// The audio thread or the builder has something new to show.
    Poll,
    WindowResized,
    Board(BoardMessage),
    Path(String),
    Open,
    Save,
    New,
    Pick(Tool),
    Undo,
    Redo,
    Rotate,
    Flip,
    Delete,
    Property(String, String),
    Control(usize, f32),
    Input(f32),
    Output(f32),
}

pub struct Gui {
    state: PersistentState<EditorState>,
    ctx: IcedNiceContext,

    schematic: Schematic,
    selected: Option<usize>,
    tool: Tool,
    pan: Vector,
    zoom: f32,
    turn: i32,
    undo: Vec<Schematic>,
    redo: Vec<Schematic>,

    path: String,
    /// What the last file operation said.
    notice: String,
    report: Report,
    scope: Vec<f32>,
    input_peak: f32,
    output_peak: f32,
    load: f32,
}

pub fn create(
    editor_state: Arc<IcedEditorState>,
    params: Arc<EditorParams>,
    shared: Arc<Shared>,
    notifier: PollSubNotifier,
    executor: AsyncExecutor<RobineSpice>,
) -> Option<IcedEditor> {
    create_iced_editor(
        editor_state,
        EditorState {
            params,
            shared,
            executor,
        },
        notifier,
        IcedNiceSettings::new()
            .with_resize_hint(ResizeHint::resizable().with_min_logical_size(MINIMUM_SIZE)),
        |state, ctx| {
            Ok(application(state, ctx, Gui::new, Gui::update, Gui::view)
                .theme(Gui::theme)
                .subscription(Gui::subscription)
                .run())
        },
    )
}

fn db(gain: f32) -> String {
    if gain > 1e-6 {
        format!("{:+.0} dB", 20.0 * gain.log10())
    } else {
        "silent".to_string()
    }
}

/// Positions of a schematic's controls as it stores them (`Wipe`), in the
/// order the circuit numbers them.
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

impl Gui {
    fn new(state: PersistentState<EditorState>, ctx: IcedNiceContext) -> Self {
        let lock = |m: &std::sync::Mutex<String>| m.lock().map(|s| s.clone()).unwrap_or_default();
        let xml = lock(&state.params.schematic);
        let path = lock(&state.params.path);
        let (schematic, notice) = match xml.trim().is_empty() {
            true => (Schematic::default(), String::new()),
            false => match Schematic::parse(&xml) {
                Ok(schematic) => (schematic, String::new()),
                Err(e) => (
                    Schematic::default(),
                    format!("saved schematic unreadable: {e}"),
                ),
            },
        };
        let report = state
            .shared
            .report
            .lock()
            .map(|r| r.clone())
            .unwrap_or_default();
        let mut gui = Self {
            state,
            ctx,
            schematic,
            selected: None,
            tool: Tool::Select,
            pan: Vector::new(0.0, 0.0),
            zoom: 1.0,
            turn: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            path,
            notice,
            report,
            scope: vec![0.0; SCOPE_SPAN],
            input_peak: 0.0,
            output_peak: 0.0,
            load: 0.0,
        };
        gui.frame();
        gui
    }

    fn theme(&self) -> Option<Theme> {
        Some(Theme::Dark)
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch(vec![
            iced::poll_events().map(|_| Message::Poll),
            iced::window_resized().map(|_| Message::WindowResized),
        ])
    }

    /// Centre the view on what is drawn.
    fn frame(&mut self) {
        let points: Vec<(i32, i32)> = self
            .schematic
            .elements
            .iter()
            .flat_map(|e| match e {
                Drawn::Symbol(s) => vec![s.position],
                Drawn::Wire(a, b) => vec![*a, *b],
            })
            .collect();
        if points.is_empty() {
            self.pan = Vector::new(300.0, 250.0);
            self.zoom = 1.0;
            return;
        }
        let fold = |f: fn(i32, i32) -> i32, pick: fn(&(i32, i32)) -> i32, start: i32| {
            points.iter().map(pick).fold(start, f) as f32
        };
        let (left, right) = (
            fold(i32::min, |p| p.0, i32::MAX),
            fold(i32::max, |p| p.0, i32::MIN),
        );
        let (top, bottom) = (
            fold(i32::min, |p| p.1, i32::MAX),
            fold(i32::max, |p| p.1, i32::MIN),
        );
        // The board is the window minus the palette and the side panel.
        let (width, height) = (720.0, 600.0);
        self.zoom = (width / (right - left + 160.0))
            .min(height / (bottom - top + 160.0))
            .clamp(0.3, 1.6);
        self.pan = Vector::new(
            width / self.zoom / 2.0 - (left + right) / 2.0,
            height / self.zoom / 2.0 - (top + bottom) / 2.0,
        );
    }

    /// Set the host's parameters to the schematic's own control positions.
    fn recall_positions(&mut self) {
        let setter = self.ctx.nice_context.param_setter();
        for (index, value) in stored_positions(&self.schematic)
            .into_iter()
            .enumerate()
            .take(CONTROLS)
        {
            let param = &self.state.params.controls[index].value;
            setter.begin_set_parameter(param);
            setter.set_parameter(param, value);
            setter.end_set_parameter(param);
        }
    }

    /// Publish the schematic: it is what the host saves and what gets built.
    fn publish(&mut self, rebuild: bool) {
        if let Ok(mut xml) = self.state.params.schematic.lock() {
            *xml = if self.schematic.elements.is_empty() {
                String::new()
            } else {
                self.schematic.to_xml()
            };
        }
        if rebuild {
            self.state.executor.execute_background(Task::Rebuild);
        }
    }

    /// Change the schematic, remembering what it was.
    fn edit(&mut self, change: impl FnOnce(&mut Schematic)) {
        self.undo.push(self.schematic.clone());
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
        let controls = stored_positions(&self.schematic).len();
        change(&mut self.schematic);
        // A control added or removed renumbers the others.
        if stored_positions(&self.schematic).len() != controls {
            self.recall_positions();
        }
        self.publish(true);
    }

    /// Replace the whole schematic (open, new, undo, redo).
    fn replace(&mut self, schematic: Schematic) {
        self.schematic = schematic;
        self.selected = None;
        self.recall_positions();
        self.publish(true);
    }

    fn selected_symbol(&self) -> Option<&Symbol> {
        match self.schematic.elements.get(self.selected?)? {
            Drawn::Symbol(symbol) => Some(symbol),
            Drawn::Wire(..) => None,
        }
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Poll => {
                let shared = &self.state.shared;
                shared.collect_garbage();
                shared.scope_read(&mut self.scope);
                self.input_peak = shared.input_peak.load(Ordering::Relaxed);
                self.output_peak = shared.output_peak.load(Ordering::Relaxed);
                self.load = shared.load.load(Ordering::Relaxed);
                if let Ok(report) = shared.report.lock() {
                    if report.serial != self.report.serial {
                        self.report = report.clone();
                    }
                }
            }
            Message::WindowResized => self.ctx.sync_window_size(),
            Message::Path(path) => self.path = path,
            Message::Open => {
                let read = std::fs::read_to_string(self.path.trim())
                    .map_err(|e| e.to_string())
                    .and_then(|xml| Schematic::parse(&xml));
                match read {
                    Ok(schematic) => {
                        self.undo.push(self.schematic.clone());
                        self.redo.clear();
                        self.replace(schematic);
                        self.frame();
                        self.remember_path();
                        self.notice = format!("opened {}", self.path.trim());
                    }
                    Err(e) => self.notice = format!("cannot open: {e}"),
                }
            }
            Message::Save => match std::fs::write(self.path.trim(), self.schematic.to_xml()) {
                Ok(()) => {
                    self.remember_path();
                    self.notice = format!("saved {}", self.path.trim());
                }
                Err(e) => self.notice = format!("cannot save: {e}"),
            },
            Message::New => {
                self.undo.push(self.schematic.clone());
                self.redo.clear();
                self.replace(Schematic::default());
                self.frame();
                self.notice = "new schematic".to_string();
            }
            Message::Pick(tool) | Message::Board(BoardMessage::Pick(tool)) => {
                self.tool = tool;
                self.turn = 0;
            }
            Message::Undo | Message::Board(BoardMessage::Undo) => {
                if let Some(previous) = self.undo.pop() {
                    self.redo.push(self.schematic.clone());
                    self.replace(previous);
                }
            }
            Message::Redo | Message::Board(BoardMessage::Redo) => {
                if let Some(next) = self.redo.pop() {
                    self.undo.push(self.schematic.clone());
                    self.replace(next);
                }
            }
            Message::Rotate | Message::Board(BoardMessage::Rotate) => {
                if matches!(self.tool, Tool::Place(_)) {
                    self.turn -= 1;
                } else if let Some(index) = self.selected {
                    self.edit(|s| {
                        if let Some(Drawn::Symbol(symbol)) = s.elements.get_mut(index) {
                            symbol.rotation -= 1;
                        }
                    });
                }
            }
            Message::Flip | Message::Board(BoardMessage::Flip) => {
                if let Some(index) = self.selected {
                    self.edit(|s| {
                        if let Some(Drawn::Symbol(symbol)) = s.elements.get_mut(index) {
                            symbol.flip = !symbol.flip;
                        }
                    });
                }
            }
            Message::Delete | Message::Board(BoardMessage::Delete) => {
                if let Some(index) = self.selected.take() {
                    self.edit(|s| {
                        if index < s.elements.len() {
                            s.elements.remove(index);
                        }
                    });
                }
            }
            Message::Board(BoardMessage::Cancel) => {
                self.tool = Tool::Select;
                self.selected = None;
            }
            Message::Board(BoardMessage::Select(index)) => self.selected = index,
            Message::Board(BoardMessage::MoveBy { index, by }) => {
                self.edit(|s| match s.elements.get_mut(index) {
                    Some(Drawn::Symbol(symbol)) => {
                        symbol.position = (symbol.position.0 + by.0, symbol.position.1 + by.1);
                    }
                    Some(Drawn::Wire(a, b)) => {
                        *a = (a.0 + by.0, a.1 + by.1);
                        *b = (b.0 + by.0, b.1 + by.1);
                    }
                    None => {}
                })
            }
            Message::Board(BoardMessage::Wire(from, to)) => self.edit(|s| {
                let corner = elbow(from, to);
                for (a, b) in [(from, corner), (corner, to)] {
                    if a != b {
                        s.elements.push(Drawn::Wire(a, b));
                    }
                }
            }),
            Message::Board(BoardMessage::Place(at)) => {
                if let Tool::Place(kind) = self.tool.clone() {
                    let turn = self.turn;
                    self.edit(|s| {
                        if let Some(mut symbol) = Symbol::new(&kind, at, s) {
                            symbol.rotation = turn;
                            s.elements.push(Drawn::Symbol(symbol));
                        }
                    });
                    self.selected = Some(self.schematic.elements.len() - 1);
                }
            }
            Message::Board(BoardMessage::Pan(by)) => self.pan = self.pan + by,
            Message::Board(BoardMessage::Zoom { factor, around }) => {
                // Keep the point under the cursor where it is.
                let zoom = (self.zoom * factor).clamp(0.2, 6.0);
                self.pan = Vector::new(
                    self.pan.x + around.x / zoom - around.x / self.zoom,
                    self.pan.y + around.y / zoom - around.y / self.zoom,
                );
                self.zoom = zoom;
            }
            Message::Property(key, value) => {
                if let Some(index) = self.selected {
                    self.edit(|s| {
                        if let Some(Drawn::Symbol(symbol)) = s.elements.get_mut(index) {
                            symbol.attrs.set(&key, value);
                        }
                    });
                }
            }
            Message::Control(index, value) => {
                let setter = self.ctx.nice_context.param_setter();
                let param = &self.state.params.controls[index].value;
                setter.begin_set_parameter(param);
                setter.set_parameter(param, value);
                setter.end_set_parameter(param);
                // Keep the schematic's own record of the position. The
                // audio thread follows the parameter: nothing to rebuild.
                let name = self.report.controls.get(index).map(|c| c.name.clone());
                let wipe = format!("{}", (value * 1000.0).round() / 1000.0);
                for element in &mut self.schematic.elements {
                    if let Drawn::Symbol(symbol) = element {
                        if Some(symbol.name()) == name.as_deref()
                            && symbol.attrs.contains_key("Wipe")
                        {
                            symbol.attrs.set("Wipe", wipe.clone());
                        }
                    }
                }
                self.publish(false);
            }
            Message::Input(value) => self.set_normalized(|p| &p.input, value),
            Message::Output(value) => self.set_normalized(|p| &p.output, value),
        }
    }

    fn set_normalized(&self, pick: impl Fn(&EditorParams) -> &FloatParam, value: f32) {
        let setter = self.ctx.nice_context.param_setter();
        let param = pick(&self.state.params);
        setter.begin_set_parameter(param);
        setter.set_parameter_normalized(param, value);
        setter.end_set_parameter(param);
    }

    fn remember_path(&self) {
        if let Ok(mut path) = self.state.params.path.lock() {
            *path = self.path.trim().to_string();
        }
    }

    fn status(&self) -> String {
        let circuit = match &self.report.error {
            Some(error) => format!("not running: {error}"),
            None if self.schematic.elements.is_empty() => {
                "empty schematic: the signal passes through".to_string()
            }
            None => format!(
                "running: {} nodes, {} nonlinear ports, {} states, {} controls, {:.0} % of one core",
                self.report.nodes,
                self.report.ports,
                self.report.states,
                self.report.controls.len(),
                100.0 * self.load
            ),
        };
        match self.notice.is_empty() {
            true => circuit,
            false => format!("{circuit}   |   {}", self.notice),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let tool = |label: &'static str, tool: Tool| {
            let chosen = self.tool == tool;
            button(text(label).size(13))
                .style(if chosen {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::Pick(tool))
        };
        let act = |label: &'static str, message: Message, enabled: bool| {
            button(text(label).size(13))
                .style(button::secondary)
                .on_press_maybe(enabled.then_some(message))
        };
        let toolbar = row![
            text_input("path of a .schx schematic", &self.path)
                .on_input(Message::Path)
                .on_submit(Message::Open)
                .size(13)
                .width(360),
            act("Open", Message::Open, !self.path.trim().is_empty()),
            act("Save", Message::Save, !self.path.trim().is_empty()),
            act("New", Message::New, true),
            text("   "),
            tool("Select", Tool::Select),
            tool("Wire", Tool::Wire),
            text("   "),
            act("Undo", Message::Undo, !self.undo.is_empty()),
            act("Redo", Message::Redo, !self.redo.is_empty()),
            act(
                "Rotate",
                Message::Rotate,
                self.selected.is_some() || matches!(self.tool, Tool::Place(_))
            ),
            act("Flip", Message::Flip, self.selected_symbol().is_some()),
            act("Delete", Message::Delete, self.selected.is_some()),
        ]
        .spacing(6)
        .align_y(iced::Center);

        let palette = PALETTE.iter().fold(
            Column::new().spacing(3).push(text("Components").size(13)),
            |column, (kind, label)| {
                let chosen = self.tool == Tool::Place(kind.to_string());
                column.push(
                    button(text(*label).size(12))
                        .width(Fill)
                        .style(if chosen {
                            button::primary
                        } else {
                            button::text
                        })
                        .on_press(Message::Pick(Tool::Place(kind.to_string()))),
                )
            },
        );

        let board = Element::from(
            canvas(Board {
                schematic: &self.schematic,
                selected: self.selected,
                tool: &self.tool,
                pan: self.pan,
                zoom: self.zoom,
                turn: self.turn,
            })
            .width(Fill)
            .height(Fill),
        )
        .map(Message::Board);

        let mut side = Column::new().spacing(6);
        side = side.push(text("Properties").size(13));
        match self.selected_symbol() {
            Some(symbol) => {
                side = side.push(text(symbol.kind.clone()).size(12));
                for (key, value) in symbol.attrs.iter().filter(|(key, _)| *key != "Description") {
                    let key = key.to_string();
                    side = side.push(
                        row![
                            text(key.clone()).size(12).width(84),
                            text_input("", value)
                                .on_input(move |v| Message::Property(key.clone(), v))
                                .size(12),
                        ]
                        .spacing(4)
                        .align_y(iced::Center),
                    );
                }
            }
            None => side = side.push(text("Pick a component to edit it.").size(12)),
        }

        side = side.push(text("Controls").size(13));
        if self.report.controls.is_empty() {
            side = side.push(text("This circuit has no potentiometer.").size(12));
        }
        for (index, control) in self.report.controls.iter().enumerate().take(CONTROLS) {
            let value = self.state.params.controls[index].value.value();
            side = side.push(
                row![
                    text(control.name.clone()).size(12).width(84),
                    slider(0.0..=1.0, value, move |v| Message::Control(index, v)).step(0.001f32),
                    text(format!("{value:.2}")).size(12).width(30),
                ]
                .spacing(4)
                .align_y(iced::Center),
            );
        }
        if self.report.controls.len() > CONTROLS {
            side = side.push(
                text(format!(
                    "{} more are not shown.",
                    self.report.controls.len() - CONTROLS
                ))
                .size(12),
            );
        }

        let params = &self.state.params;
        let level = |label: &'static str, param: &FloatParam, on: fn(f32) -> Message, peak: f32| {
            row![
                text(label).size(12).width(84),
                slider(0.0..=1.0, param.unmodulated_normalized_value(), on).step(0.001f32),
                text(db(peak)).size(12).width(52),
            ]
            .spacing(4)
            .align_y(iced::Center)
        };
        side = side
            .push(text("Levels").size(13))
            .push(level(
                "Input",
                &params.input,
                Message::Input,
                self.input_peak,
            ))
            .push(level(
                "Output",
                &params.output,
                Message::Output,
                self.output_peak,
            ))
            .push(text("Output").size(13))
            .push(
                canvas(Scope {
                    samples: &self.scope,
                })
                .width(Fill)
                .height(120),
            );
        for warning in &self.report.warnings {
            side = side.push(text(warning.clone()).size(11));
        }

        column![
            container(toolbar).padding(6),
            row![
                container(scrollable(palette)).width(170).padding(6),
                board,
                container(scrollable(side)).width(290).padding(8),
            ]
            .height(Fill),
            container(text(self.status()).size(12)).padding(6),
        ]
        .into()
    }
}
