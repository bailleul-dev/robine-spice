//! The editor window: toolbar, palette, board, properties, controls, scope.

use crate::board::{Board, BoardMessage, Scope, Tool};
use crate::document::Document;
use crate::oversample::FACTORS;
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
use robine_spice_schematic::{catalog::PALETTE, Element as Drawn, Schematic};
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub const INITIAL_SIZE: LogicalSize<f32> = LogicalSize::new(1180.0, 760.0);
const MINIMUM_SIZE: LogicalSize<f32> = LogicalSize::new(820.0, 520.0);
/// Output samples shown by the oscilloscope.
const SCOPE_SPAN: usize = 1024;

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
    /// Open the schematic whose path is in the field.
    Open,
    /// Ask which schematic to open.
    Browse,
    Save,
    /// Ask where to save.
    SaveAs,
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
    Oversampling(u32),
}

pub struct Gui {
    state: PersistentState<EditorState>,
    ctx: IcedNiceContext,

    doc: Document,
    tool: Tool,
    pan: Vector,
    zoom: f32,
    turn: i32,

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
            doc: Document::new(schematic),
            tool: Tool::Select,
            pan: Vector::new(0.0, 0.0),
            zoom: 1.0,
            turn: 0,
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
            .doc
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
        for (index, value) in self
            .doc
            .stored_positions()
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
            *xml = if self.doc.schematic.elements.is_empty() {
                String::new()
            } else {
                self.doc.schematic.to_xml()
            };
        }
        if rebuild {
            self.state.executor.execute_background(Task::Rebuild);
        }
    }

    /// Apply an edit and, if it changed anything, build the result.
    fn edit(&mut self, change: impl FnOnce(&mut Document) -> bool) {
        let controls = self.doc.stored_positions().len();
        if change(&mut self.doc) {
            // A control added or removed renumbers the others.
            if self.doc.stored_positions().len() != controls {
                self.recall_positions();
            }
            self.publish(true);
        }
    }

    /// The whole schematic changed (open, new, undo, redo): the controls
    /// go where it has them.
    fn replaced(&mut self) {
        self.recall_positions();
        self.publish(true);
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
            Message::Open => self.open(),
            Message::Browse => {
                if let Some(path) = self.dialog().pick_file() {
                    self.path = path.to_string_lossy().into_owned();
                    self.open();
                }
            }
            Message::Save if !self.path.trim().is_empty() => self.save(),
            Message::Save | Message::SaveAs => {
                let name = std::path::Path::new(self.path.trim())
                    .file_name()
                    .map_or("schematic.schx".into(), |n| {
                        n.to_string_lossy().into_owned()
                    });
                if let Some(path) = self.dialog().set_file_name(name).save_file() {
                    self.path = path.to_string_lossy().into_owned();
                    self.save();
                }
            }
            Message::New => {
                self.doc.replace(Schematic::default());
                self.replaced();
                self.frame();
                self.notice = "new schematic".to_string();
            }
            Message::Pick(tool) | Message::Board(BoardMessage::Pick(tool)) => {
                self.tool = tool;
                self.turn = 0;
            }
            Message::Undo | Message::Board(BoardMessage::Undo) => {
                if self.doc.undo() {
                    self.replaced();
                }
            }
            Message::Redo | Message::Board(BoardMessage::Redo) => {
                if self.doc.redo() {
                    self.replaced();
                }
            }
            Message::Rotate | Message::Board(BoardMessage::Rotate) => {
                if matches!(self.tool, Tool::Place(_)) {
                    self.turn -= 1;
                } else {
                    self.edit(Document::rotate);
                }
            }
            Message::Flip | Message::Board(BoardMessage::Flip) => self.edit(Document::flip),
            Message::Delete | Message::Board(BoardMessage::Delete) => self.edit(Document::delete),
            Message::Board(BoardMessage::Cancel) => {
                self.tool = Tool::Select;
                self.doc.selected.clear();
            }
            Message::Board(BoardMessage::Select(indices)) => self.doc.select(indices),
            Message::Board(BoardMessage::Toggle(index)) => self.doc.toggle(index),
            Message::Board(BoardMessage::SelectAll) => {
                self.tool = Tool::Select;
                self.doc.select_all();
            }
            Message::Board(BoardMessage::MoveBy(by)) => self.edit(|d| d.move_by(by)),
            Message::Board(BoardMessage::Wire(from, to)) => self.edit(|d| d.wire(from, to)),
            Message::Board(BoardMessage::Place(at)) => {
                if let Tool::Place(kind) = self.tool.clone() {
                    let turn = self.turn;
                    self.edit(|d| d.place(&kind, at, turn));
                }
            }
            Message::Board(BoardMessage::Pan(by)) => self.pan += by,
            Message::Board(BoardMessage::Zoom { factor, around }) => {
                // Keep the point under the cursor where it is.
                let zoom = (self.zoom * factor).clamp(0.2, 6.0);
                self.pan = Vector::new(
                    self.pan.x + around.x / zoom - around.x / self.zoom,
                    self.pan.y + around.y / zoom - around.y / self.zoom,
                );
                self.zoom = zoom;
            }
            Message::Property(key, value) => self.edit(|d| d.set_property(&key, value)),
            Message::Control(index, value) => {
                let setter = self.ctx.nice_context.param_setter();
                let param = &self.state.params.controls[index].value;
                setter.begin_set_parameter(param);
                setter.set_parameter(param, value);
                setter.end_set_parameter(param);
                // Keep the schematic's own record of the position. The
                // audio thread follows the parameter: nothing to rebuild.
                if let Some(control) = self.report.controls.get(index) {
                    self.doc.set_wipe(&control.name.clone(), value);
                }
                self.publish(false);
            }
            Message::Input(value) => self.set_normalized(|p| &p.input, value),
            Message::Output(value) => self.set_normalized(|p| &p.output, value),
            Message::Oversampling(factor) => {
                let chosen = &self.state.params.oversampling;
                if chosen.swap(factor, Ordering::Relaxed) != factor {
                    self.state.executor.execute_background(Task::Rebuild);
                }
            }
        }
    }

    /// The system's file dialog, opened where the current schematic is.
    fn dialog(&self) -> rfd::FileDialog {
        let dialog = rfd::FileDialog::new().add_filter("LiveSPICE schematic", &["schx"]);
        match std::path::Path::new(self.path.trim()).parent() {
            Some(folder) if folder.is_dir() => dialog.set_directory(folder),
            _ => dialog,
        }
    }

    /// Open the schematic at `self.path`.
    fn open(&mut self) {
        let read = std::fs::read_to_string(self.path.trim())
            .map_err(|e| e.to_string())
            .and_then(|xml| Schematic::parse(&xml));
        match read {
            Ok(schematic) => {
                self.doc.replace(schematic);
                self.replaced();
                self.frame();
                self.remember_path();
                self.notice = format!("opened {}", self.path.trim());
            }
            Err(e) => self.notice = format!("cannot open: {e}"),
        }
    }

    /// Save the schematic to `self.path`.
    fn save(&mut self) {
        match std::fs::write(self.path.trim(), self.doc.schematic.to_xml()) {
            Ok(()) => {
                self.remember_path();
                self.notice = format!("saved {}", self.path.trim());
            }
            Err(e) => self.notice = format!("cannot save: {e}"),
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
            None if self.doc.schematic.elements.is_empty() => {
                "empty schematic: the signal passes through".to_string()
            }
            None => format!(
                "running: {} nodes, {} nonlinear ports, {} states, {} controls, {}, {:.0} % of one core",
                self.report.nodes,
                self.report.ports,
                self.report.states,
                self.report.controls.len(),
                match self.report.oversampling {
                    0 | 1 => "at the host's rate".to_string(),
                    factor => format!("at {factor} times the host's rate"),
                },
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
                .width(280),
            act("Open...", Message::Browse, true),
            act("Save", Message::Save, true),
            act("Save as...", Message::SaveAs, true),
            act("New", Message::New, true),
            text("   "),
            tool("Select", Tool::Select),
            tool("Wire", Tool::Wire),
            text("   "),
            act("Undo", Message::Undo, self.doc.can_undo()),
            act("Redo", Message::Redo, self.doc.can_redo()),
            act(
                "Rotate",
                Message::Rotate,
                !self.doc.selected.is_empty() || matches!(self.tool, Tool::Place(_))
            ),
            act("Flip", Message::Flip, !self.doc.selected.is_empty()),
            act("Delete", Message::Delete, !self.doc.selected.is_empty()),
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
                schematic: &self.doc.schematic,
                selected: &self.doc.selected,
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
        match self.doc.selected_symbol() {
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
            None if self.doc.selected.len() > 1 => {
                side = side
                    .push(text(format!("{} elements picked.", self.doc.selected.len())).size(12))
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
            .push(text("Oversampling").size(13))
            .push(
                FACTORS
                    .iter()
                    .fold(iced::widget::Row::new().spacing(4), |row, &factor| {
                        let chosen = params.oversampling.load(Ordering::Relaxed) == factor;
                        row.push(
                            button(text(format!("{factor}x")).size(12))
                                .style(if chosen {
                                    button::primary
                                } else {
                                    button::secondary
                                })
                                .on_press(Message::Oversampling(factor)),
                        )
                    }),
            )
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
