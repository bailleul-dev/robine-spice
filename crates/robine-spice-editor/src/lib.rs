//! Schematic editor and live player for robine-spice circuits, as a
//! standalone application, a CLAP plugin and a VST3 plugin.
//!
//! The schematic is a LiveSPICE `.schx` document. Every edit converts it to
//! a netlist and builds a new circuit off the audio thread, which then
//! swaps it in between two blocks.

mod board;
mod document;
mod gui;
mod oversample;
mod shared;

use nice_plug::prelude::*;
use nice_plug_iced::{iced::PollSubNotifier, IcedEditor, IcedEditorState};
use oversample::Oversampler;
use shared::{Engine, Shared, CONTROLS};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// One of the generic parameters a host can automate. Which control of the
/// circuit it moves depends on the circuit: the first parameter moves its
/// first control, and so on.
#[derive(Params)]
pub struct ControlParam {
    #[id = "control"]
    pub value: FloatParam,
}

#[derive(Params)]
pub struct EditorParams {
    /// The schematic, as `.schx` text: saved with the host's project.
    #[persist = "schematic"]
    pub schematic: Arc<Mutex<String>>,
    /// Where the schematic was last opened from or saved to.
    #[persist = "path"]
    pub path: Arc<Mutex<String>>,
    /// How many times the host's rate the circuit runs at: 1, 2, 4 or 8.
    #[persist = "oversampling"]
    pub oversampling: Arc<AtomicU32>,

    /// Volts at the circuit's input for a full-scale sample.
    #[id = "input"]
    pub input: FloatParam,
    /// Gain applied to the circuit's output voltage.
    #[id = "output"]
    pub output: FloatParam,

    #[nested(array, group = "Control")]
    pub controls: [ControlParam; CONTROLS],
}

impl Default for EditorParams {
    fn default() -> Self {
        Self::with_positions(&[])
    }
}

impl EditorParams {
    /// Parameters whose controls start at `positions` (0.5 beyond them).
    fn with_positions(positions: &[f32]) -> Self {
        let gain = |name: &str, default_db: f32, min_db: f32, max_db: f32| {
            FloatParam::new(
                name,
                util::db_to_gain(default_db),
                FloatRange::gain_range(min_db, max_db),
            )
            .with_smoother(SmoothingStyle::Logarithmic(30.0))
            .with_unit(" dB")
            .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
            .with_string_to_value(formatters::s2v_f32_gain_to_db())
        };
        Self {
            schematic: Arc::new(Mutex::new(String::new())),
            path: Arc::new(Mutex::new(String::new())),
            oversampling: Arc::new(AtomicU32::new(1)),
            input: gain("Input level", 0.0, -36.0, 24.0),
            output: gain("Output level", -12.0, -60.0, 24.0),
            controls: std::array::from_fn(|i| ControlParam {
                value: FloatParam::new(
                    format!("Control {}", i + 1),
                    positions.get(i).copied().unwrap_or(0.5).clamp(0.0, 1.0),
                    FloatRange::Linear { min: 0.0, max: 1.0 },
                ),
            }),
        }
    }

    /// Current positions of the generic controls.
    pub fn positions(&self) -> [f32; CONTROLS] {
        std::array::from_fn(|i| self.controls[i].value.value())
    }
}

/// Work done away from the audio thread.
#[derive(Debug, Clone, Copy)]
pub enum Task {
    /// Build the schematic again and hand it to the audio thread.
    Rebuild,
}

pub struct RobineSpice {
    params: Arc<EditorParams>,
    shared: Arc<Shared>,
    editor_state: Arc<IcedEditorState>,
    notifier: PollSubNotifier,

    engine: Box<Engine>,
    /// Control positions last given to the running circuit.
    applied: [f32; CONTROLS],
    /// State of the DC blocker on the output.
    blocker: (f32, f32),
    blocker_pole: f32,
    sample_rate: f32,
    /// Delay last reported to the host, in samples.
    latency: u32,
}

/// Environment variable naming a schematic to start with, for the
/// standalone application (`ROBINE_SPICE_SCHEMATIC=amp.schx robine-spice-editor`).
/// A host's saved state, when there is one, replaces it.
const START_WITH: &str = "ROBINE_SPICE_SCHEMATIC";
/// Environment variable giving the oversampling to start with (1, 2, 4 or
/// 8), under the same conditions.
const START_AT: &str = "ROBINE_SPICE_OVERSAMPLING";

impl Default for RobineSpice {
    fn default() -> Self {
        let mut params = EditorParams::default();
        if let Some(path) = std::env::var_os(START_WITH) {
            if let Ok(xml) = std::fs::read_to_string(&path) {
                // The controls start where the schematic has them.
                let positions = robine_spice_schematic::Schematic::parse(&xml)
                    .map(|s| document::stored_positions(&s))
                    .unwrap_or_default();
                params = EditorParams::with_positions(&positions);
                *params.schematic.lock().unwrap() = xml;
                *params.path.lock().unwrap() = path.to_string_lossy().into_owned();
            }
        }
        if let Some(factor) = std::env::var(START_AT).ok().and_then(|f| f.parse().ok()) {
            params
                .oversampling
                .store(oversample::nearest_factor(factor), Ordering::Relaxed);
        }
        Self {
            params: Arc::new(params),
            shared: Arc::new(Shared::default()),
            editor_state: IcedEditorState::from_size(gui::INITIAL_SIZE, 1.0),
            notifier: PollSubNotifier::new(),
            engine: Box::new(Engine {
                processor: None,
                over: Oversampler::new(1),
            }),
            applied: [f32::NAN; CONTROLS],
            blocker: (0.0, 0.0),
            blocker_pole: 0.999,
            sample_rate: 48_000.0,
            latency: 0,
        }
    }
}

impl Plugin for RobineSpice {
    const NAME: &'static str = "Robine Spice";
    const VENDOR: &'static str = "Robine";
    const URL: &'static str = "https://github.com/bailleul-dev/robine-spice";
    const EMAIL: &'static str = "guillaume.bailleul@gmail.com";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            ..AudioIOLayout::const_default()
        },
    ];

    type Editor = IcedEditor;
    type SysExMessage = ();
    type BackgroundTask = Task;

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn task_executor(&mut self) -> TaskExecutor<Self> {
        let (params, shared, notifier) = (
            self.params.clone(),
            self.shared.clone(),
            self.notifier.clone(),
        );
        Box::new(move |task| match task {
            Task::Rebuild => {
                let xml = params
                    .schematic
                    .lock()
                    .map(|x| x.clone())
                    .unwrap_or_default();
                shared.rebuild(
                    &xml,
                    &params.positions(),
                    params.oversampling.load(Ordering::Relaxed),
                );
                notifier.notify();
            }
        })
    }

    fn editor(&mut self, async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        gui::create(
            self.editor_state.clone(),
            self.params.clone(),
            self.shared.clone(),
            self.notifier.clone(),
            async_executor,
        )
    }

    fn activate(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        context: &mut impl ActivateContext<Self>,
    ) -> bool {
        self.sample_rate = buffer_config.sample_rate;
        // One pole at 10 Hz: the circuit's output rides on its bias.
        self.blocker_pole = (-std::f32::consts::TAU * 10.0 / self.sample_rate).exp();
        self.shared
            .sample_rate
            .store(self.sample_rate, Ordering::Relaxed);
        // The oversampling filters delay the signal, and the host lines the
        // other tracks up with it. The delay depends on the factor alone,
        // so it is known before the circuit is built; a host is best told
        // here, where it expects it.
        let factor = self.params.oversampling.load(Ordering::Relaxed);
        self.latency = Oversampler::new(factor).latency();
        context.set_latency_samples(self.latency);
        // The state, if any, is restored by now: build the circuit for it.
        context.execute(Task::Rebuild);
        true
    }

    fn reset(&mut self) {
        self.blocker = (0.0, 0.0);
        self.engine.over.reset();
        if let Some(processor) = &mut self.engine.processor {
            processor.reset();
        }
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        let started = Instant::now();
        // A newer circuit, if one is waiting. The old one is sent away to be
        // freed; if nobody collects, it is leaked rather than freed here.
        while let Some(newer) = self.shared.to_audio.pop() {
            let older = std::mem::replace(&mut self.engine, newer);
            if let Err(stuck) = self.shared.garbage.push(older) {
                std::mem::forget(stuck);
            }
            self.applied = [f32::NAN; CONTROLS];
            self.blocker = (0.0, 0.0);
            // Only an oversampling changed while running moves the delay.
            let latency = self.engine.over.latency();
            if latency != self.latency {
                self.latency = latency;
                context.set_latency_samples(latency);
            }
        }

        let samples = buffer.samples();
        let channels = buffer.as_slice();
        let (mut input_peak, mut output_peak) = (0.0f32, 0.0f32);
        let Engine { processor, over } = &mut *self.engine;
        match processor {
            Some(processor) => {
                let controls = processor.controls().len().min(CONTROLS);
                for (index, applied) in self.applied.iter_mut().enumerate().take(controls) {
                    let value = self.params.controls[index].value.value();
                    if value != *applied {
                        processor.set_control(index, f64::from(value));
                        *applied = value;
                    }
                }
                let scale = 1.0 / channels.len().max(1) as f32;
                for i in 0..samples {
                    let dry: f32 = channels.iter().map(|c| c[i]).sum::<f32>() * scale;
                    let volts = dry * self.params.input.smoothed.next();
                    let raw = over.process(volts, &mut |v| processor.process_sample(v));
                    // y[n] = x[n] - x[n-1] + p y[n-1]
                    let blocked = raw - self.blocker.0 + self.blocker_pole * self.blocker.1;
                    self.blocker = (raw, blocked);
                    let wet = blocked * self.params.output.smoothed.next();
                    // A circuit that went wrong must not reach the speakers.
                    let wet = if wet.is_finite() {
                        wet.clamp(-4.0, 4.0)
                    } else {
                        0.0
                    };
                    for channel in channels.iter_mut() {
                        channel[i] = wet;
                    }
                    self.shared.scope_push(wet);
                    input_peak = input_peak.max(dry.abs());
                    output_peak = output_peak.max(wet.abs());
                }
            }
            // No circuit: the signal passes through, as late as a circuit
            // would give it back, so that the delay the host was told holds.
            None => {
                for i in 0..samples {
                    let dry = channels.first().map_or(0.0, |c| c[i]);
                    let late = over.process(dry, &mut |v| v);
                    for channel in channels.iter_mut() {
                        channel[i] = late;
                    }
                    self.shared.scope_push(late);
                    input_peak = input_peak.max(dry.abs());
                    output_peak = output_peak.max(late.abs());
                }
            }
        }

        if self.editor_state.is_open() && samples > 0 {
            let block = samples as f32 / self.sample_rate;
            let load = started.elapsed().as_secs_f32() / block;
            // Peaks fall back slowly so that they can be read.
            let decay = |old: f32, new: f32| new.max(old * 0.95);
            let s = &self.shared;
            s.input_peak.store(
                decay(s.input_peak.load(Ordering::Relaxed), input_peak),
                Ordering::Relaxed,
            );
            s.output_peak.store(
                decay(s.output_peak.load(Ordering::Relaxed), output_peak),
                Ordering::Relaxed,
            );
            s.load.store(
                0.9 * s.load.load(Ordering::Relaxed) + 0.1 * load,
                Ordering::Relaxed,
            );
            self.notifier.notify();
        }
        ProcessStatus::Normal
    }
}

impl ClapPlugin for RobineSpice {
    const CLAP_ID: &'static str = "dev.bailleul.robine-spice";
    const CLAP_DESCRIPTION: Option<&'static str> =
        Some("Draw an analog circuit and play through it");
    const CLAP_MANUAL_URL: Option<&'static str> = Some(Self::URL);
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::Distortion,
        ClapFeature::Stereo,
        ClapFeature::Mono,
    ];
}

impl Vst3Plugin for RobineSpice {
    const VST3_CLASS_ID: [u8; 16] = *b"RobineSpiceEdit1";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Distortion];
}

nice_export_clap!(RobineSpice);
nice_export_vst3!(RobineSpice);
