//! What the audio thread, the editor and the background builder share.
//!
//! The audio thread never waits and never allocates: a new circuit reaches
//! it through a lock-free queue, already built, and the one it replaces
//! goes back through another queue to be freed elsewhere.

use crate::oversample::Oversampler;
use atomic_float::AtomicF32;
use crossbeam_queue::ArrayQueue;
use robine_spice::{Circuit, Processor};
use robine_spice_schematic::Schematic;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;

/// How many of a circuit's controls can be driven by the host.
pub const CONTROLS: usize = 12;
/// Samples of output kept for the oscilloscope.
pub const SCOPE: usize = 4096;

/// A circuit ready to run, or nothing (the signal then passes through).
pub struct Engine {
    /// Built for the host's rate times the oversampler's factor.
    pub processor: Option<Processor>,
    pub over: Oversampler,
}

/// One of the running circuit's controls, as the editor shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlInfo {
    pub name: String,
}

/// The outcome of the last build.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Why the schematic could not be built, if it could not.
    pub error: Option<String>,
    /// Things the netlist reader accepted but does not simulate.
    pub warnings: Vec<String>,
    pub controls: Vec<ControlInfo>,
    pub nodes: usize,
    pub ports: usize,
    pub states: usize,
    /// How many times the host's rate the circuit runs at.
    pub oversampling: u32,
    /// Bumped at every build, so the editor knows the report is new.
    pub serial: u64,
}

pub struct Shared {
    pub to_audio: ArrayQueue<Box<Engine>>,
    pub garbage: ArrayQueue<Box<Engine>>,
    pub report: Mutex<Report>,
    pub sample_rate: AtomicF32,
    pub input_peak: AtomicF32,
    pub output_peak: AtomicF32,
    /// Share of the block's duration spent processing it.
    pub load: AtomicF32,
    scope: Vec<AtomicU32>,
    scope_at: AtomicUsize,
}

impl Default for Shared {
    fn default() -> Shared {
        Shared {
            to_audio: ArrayQueue::new(4),
            garbage: ArrayQueue::new(16),
            report: Mutex::new(Report::default()),
            sample_rate: AtomicF32::new(0.0),
            input_peak: AtomicF32::new(0.0),
            output_peak: AtomicF32::new(0.0),
            load: AtomicF32::new(0.0),
            scope: (0..SCOPE).map(|_| AtomicU32::new(0)).collect(),
            scope_at: AtomicUsize::new(0),
        }
    }
}

impl Shared {
    /// Audio thread: record one output sample.
    #[inline]
    pub fn scope_push(&self, sample: f32) {
        let at = self.scope_at.load(Ordering::Relaxed);
        self.scope[at].store(sample.to_bits(), Ordering::Relaxed);
        self.scope_at.store((at + 1) % SCOPE, Ordering::Relaxed);
    }

    /// Editor: the last `out.len()` output samples, oldest first.
    pub fn scope_read(&self, out: &mut [f32]) {
        let at = self.scope_at.load(Ordering::Relaxed);
        let n = out.len().min(SCOPE);
        for (k, slot) in out.iter_mut().take(n).enumerate() {
            let index = (at + SCOPE - n + k) % SCOPE;
            *slot = f32::from_bits(self.scope[index].load(Ordering::Relaxed));
        }
    }

    /// Free the circuits the audio thread has finished with. Anywhere but
    /// on the audio thread.
    pub fn collect_garbage(&self) {
        while self.garbage.pop().is_some() {}
    }

    /// Build the schematic `xml` at `oversampling` times the current sample
    /// rate, with its controls at `positions`, and hand the result to the
    /// audio thread. An empty schematic or one that does not build leaves
    /// the running circuit in place and says why in the report.
    pub fn rebuild(&self, xml: &str, positions: &[f32], oversampling: u32) {
        self.collect_garbage();
        let mut report = Report {
            serial: self.report.lock().map_or(0, |r| r.serial) + 1,
            ..Report::default()
        };
        let over = Oversampler::new(oversampling);
        report.oversampling = over.factor();
        match self.build(xml, positions, f64::from(over.factor()), &mut report) {
            Ok(processor) => {
                // If the queue is full the audio thread is not running;
                // the newest circuit is the one that matters.
                let mut engine = Box::new(Engine { processor, over });
                while let Err(back) = self.to_audio.push(engine) {
                    engine = back;
                    let _ = self.to_audio.pop();
                }
            }
            Err(message) => report.error = Some(message),
        }
        if let Ok(mut slot) = self.report.lock() {
            *slot = report;
        }
    }

    fn build(
        &self,
        xml: &str,
        positions: &[f32],
        oversampling: f64,
        report: &mut Report,
    ) -> Result<Option<Processor>, String> {
        if xml.trim().is_empty() {
            return Ok(None);
        }
        let schematic = Schematic::parse(xml)?;
        if schematic.elements.is_empty() {
            return Ok(None);
        }
        let netlist = schematic.to_netlist("schematic")?;
        let circuit = Circuit::parse(&netlist).map_err(|e| e.to_string())?;
        report.warnings = circuit.warnings().to_vec();
        report.nodes = circuit.node_count();
        report.controls = circuit
            .controls()
            .iter()
            .map(|c| ControlInfo {
                name: c.name.clone(),
            })
            .collect();
        let rate = match self.sample_rate.load(Ordering::Relaxed) {
            rate if rate > 0.0 => f64::from(rate),
            // Not activated yet: build anyway, to report what the
            // schematic is. Activation builds again at the real rate.
            _ => 48_000.0,
        };
        let mut processor = circuit
            .build(rate * oversampling)
            .map_err(|e| e.to_string())?;
        for (index, &value) in positions.iter().enumerate().take(report.controls.len()) {
            processor.set_control(index, f64::from(value));
        }
        processor.reset();
        report.ports = processor.nonlinear_port_count();
        report.states = processor.state_count();
        Ok(Some(processor))
    }
}
