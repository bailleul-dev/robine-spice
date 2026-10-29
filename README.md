# robine-spice

![AI Declaration Format](https://img.shields.io/badge/AI_Declaration_Format-validated-blue)

Real-time simulation of analog audio circuits described by a SPICE netlist,
as a small Rust library: allocation-free on the audio path,
audio-driver-agnostic, no dependencies. It is the counterpart of
[robine-nam](https://github.com/bailleul-dev/robine-nam): where a NAM model
is a capture of one device at one setting, a netlist is the circuit itself,
knobs included.

It is proved against [ngspice](https://ngspice.sourceforge.io) and comes
with 57 circuits, most of them imported from
[LiveSPICE](https://www.livespice.org), each given a medal, from tin to platinum, by
how far it is known to be right ([grades](circuits/GRADES.md)). The tools that do the proving and
the importing are in
[robine-wavelab](https://github.com/bailleul-dev/robine-wavelab).

## Library

```toml
[dependencies]
robine-spice = { path = "crates/robine-spice" }   # no dependencies
```

```rust
use robine_spice::Circuit;

let circuit = Circuit::read("circuits/big-muff-pi.cir")?;  // parse once, off the audio thread
let mut fx = circuit.build(48_000.0)?;                     // reduce the equations, find the operating point

// Real-time safe from here: no allocation, no locks, any slice length.
let input = vec![0.0f32; 128];
let mut output = vec![0.0f32; 128];
fx.process(&input, &mut output);                           // 1.0 is one volt, in and out
let y = fx.process_sample(0.1);

// The same circuit fed by a guitar instead of an ideal source: the pickup,
// its tone and volume controls and the cable become part of the circuit.
use robine_spice::{Guitar, Source};
let mut plugged = circuit.with_source(Source::Guitar(Guitar::single_coil()))?.build(48_000.0)?;
plugged.set_control(plugged.control_index("Guitar.Volume").unwrap(), 0.6);

let sustain = fx.control_index("Sustain").unwrap();
fx.set_control(sustain, 0.8);                              // potentiometers are controls, 0..=1
fx.reset();                                                // back to the operating point
```

What the library does:

* parses a SPICE netlist: `R C L V I G E F D Q J M X`, `.model`, `.subckt`,
  `SIN` and `PULSE` sources, plus five extensions (`P` potentiometer, `U`
  vacuum tube, `A` delay line, `.input`, `.output`); the dialect is
  tabulated in the crate documentation (`cargo doc --open`);
* reduces the circuit once, at build time, to a small state-space system
  and solves the nonlinear part of it with Newton's method for every sample;
* puts a source in front of the circuit on request: a buffer's output
  resistance, or a passive guitar whose volume and tone are then controls
  like the pedal's own;
* has a delay line as a circuit element, so that delays and reverbs can be
  written as netlists: the line is ideal, and the filters, the feedback and
  the stage that saturates around it are simulated like any other circuit.
  A voltage of the circuit can sweep its time, which makes a chorus or a
  flanger;
* has oscillators as sources (sine, pulse, triangle, sawtooth) for what
  needs wobbling, their frequency a control if asked;
* exposes every potentiometer as a control that can be moved on the audio
  thread without refactoring the circuit matrix;
* allocates nothing once built: `process`, `process_in_place`,
  `process_sample`, `set_control` and `reset` are enforced allocation-free
  by a test with a counting allocator (`tests/no_alloc.rs`);
* bounds the work per sample: Newton is capped at 50 iterations, and
  `solver_stats()` reports how many it took and whether any sample hit the
  cap.

What it does not do: resampling, gain staging, parameter smoothing, audio
I/O. Those belong to the host. See [Limits](#limits) for what that means for
aliasing.

### How it works

The circuit is written as modified nodal analysis and discretised with the
trapezoidal rule (BDF2 is available through `build_with`). All of the linear
algebra that does not depend on the signal is done when the processor is
built, leaving, per sample:

1. one matrix product from the states (capacitor voltages, inductor
   currents) and the input sample;
2. a Newton solve whose size is the number of *nonlinear ports* (one per
   diode or back-to-back diode pair, two per transistor or triode, three
   per pentode or per MOSFET with its own bulk terminal), not the number of
   nodes;
3. the state update and the output, another matrix product.

Potentiometers are kept outside the factored matrix as extra linear ports,
so a control move is a low-rank correction of the reduced matrices (about a
microsecond) rather than a new factorisation.

Semiconductors follow SPICE: Shockley diodes with SPICE's reverse-bias
tail and breakdown, the Gummel-Poon transistor, the level-1 JFET and
MOSFET, `GMIN` across every junction, 27 °C. That is what makes ngspice
usable as a reference. The parameters simulated are the static ones (`IS N
RS BV IBV` for a diode; `IS BF BR NF NR ISE NE ISC NC VAF VAR IKF IKR RB
IRB RBM RE RC` for a transistor; `VTO BETA LAMBDA IS` for a JFET; `VTO KP
LAMBDA IS W L` for a MOSFET) and those of the charge a junction stores
(`CJO VJ M FC TT`, `CJE VJE MJE CJC VJC MJC TF XTF VTF ITF TR`, `CGS CGD
PB`), with a diode's or a transistor's area factor. A series resistance
is a resistor between the terminal and a node inside the device; a base
resistance that falls with the current (`RBM`, `IRB`) keeps `RB` there and
puts what it conducts beyond it in a port of the transistor. Parameters
that only act away from 27 °C or on noise (`EG XTI XTB KF AF`) are read
and have no effect; a model measured at another `TNOM`, excess phase
(`PTF`), a split base-collector capacitance (`XCJC`) and a substrate
junction (`CJS`) are refused; others are reported by
`Circuit::warnings()`.

A stored charge is a capacitance that depends on the voltage across it, so
it cannot be one of the circuit's linear states. It stays inside the
device: the Newton solve sees a current `k q(v) - h` on the junction's port,
`k` being the integration rule's factor and `h` the charge's history. It
adds no port and no state, and a model without it costs what it did.

SPICE has no vacuum tubes, so those are the library's own: Dempwolf and
Zölzer's triode with grid current, a Child-Langmuir triode, and Koren's
pentode. For the comparison they are handed to ngspice as behavioural
sources carrying the same equations.

### Accuracy

`spice-lab compare` (in robine-wavelab) gives ngspice the same flattened circuit and the same
samples, lets it solve with a time step at least eight times finer, and
compares at every sample time. The difference is this library's
discretisation error: it must shrink as the sample rate rises, by about
12 dB per octave for a second-order rule.

All 57 circuits in [`circuits/`](circuits/README.md) are compared this way,
tube amplifiers included, except the chorus, the tape echo and the ambient
reverb, whose swept delay lines SPICE cannot write; that page has the table. For the two circuits the
project started with, RMS error relative to the output signal, ngspice 46,
50 ms test signal:

| rate | MXR Distortion + (1 V peak in) | Big Muff Pi (0.2 V peak in) |
|-----:|-------------------------------:|----------------------------:|
| 48 kHz  | -51.2 dB | -42.6 dB |
| 96 kHz  | -62.1 dB | -52.9 dB |
| 192 kHz | -73.9 dB | -64.9 dB |
| 384 kHz | -86.1 dB | -76.7 dB |

The numbers are worse when the circuit switches hard. With the Distortion +
at full drive and 2 V in, the op-amp slams between its rails in less than a
sample; at 48 kHz the edges then land a fraction of a sample off (-19 dB),
and it takes 384 kHz to get back to -51 dB. That is aliasing rather than a
solver fault, and BDF2 measures about the same.

`cargo test` holds eight circuits (Distortion +, Big Muff, Rat, JCM800
preamp, Fender 5E3, Klon Centaur, and two written to cover the MOSFET and
the stored charges) to committed ngspice output at 192 kHz, so a regression
in the solver or in any device model fails the build without ngspice
installed. It also runs every circuit of the library with its controls at
both ends of their travel and fails if the solver ever gives up.

### Speed

Apple M1, one core, release build ([`BENCH.md`](BENCH.md) and the survey in
[`circuits/README.md`](circuits/README.md)):

| circuit | ports | states | ns/sample at 48 kHz | CPU at 48 kHz |
|---------|------:|-------:|--------------------:|--------------:|
| MXR Distortion + | 3 | 6 | 359 | 1.7 % |
| Pro Co Rat | 5 | 10 | 875 | 4.2 % |
| Big Muff Pi | 10 | 13 | 1953 | 9.4 % |
| Marshall JCM800 2203 preamp | 8 | 11 | 2919 | 14.0 % |
| Fender 5E3, whole amplifier | 12 | 15 | 4667 | 22.4 % |

The cost is dominated by the dense Newton solve, which grows with the cube
of the number of ports, and for tubes by the power laws of their models.

## Limits

* **Aliasing.** A nonlinear circuit creates harmonics above half the sample
  rate and the library does not resample. Run the processor at 2x to 8x and
  filter in the host; it accepts any rate.
* **Components.** No switch that can be thrown while running, and no
  time-varying source other than the input and the `SIN` and `PULSE`
  oscillators (no `PWL`, no `EXP`). Transformers are ideal
  (add inductors around them for a real one, as the 5E3 netlist does).
  Op-amps are either subcircuits (gain stage with one pole, diode clamps to
  the rails, output resistance) or a bare high-gain source that never
  clips.
* **Device detail.** No temperature: the circuit is at 27 °C, where
  vendor models are measured. A MOSFET is level 1 without body effect and
  without gate or junction capacitance; its body diode is there.
* **A swept delay line reads its sweep voltage one sample late**, and has
  no equivalent in SPICE: a circuit that uses one is not compared with
  ngspice.
* **Controls step.** `set_control` on a potentiometer changes the circuit
  instantly; ramp the value from the host to avoid zipper noise. Delay
  times glide by themselves, and an oscillator whose frequency is moved
  carries on from where it is in its period.
* **Delay lines are ideal.** No model of a bucket-brigade chip (clock,
  aliasing, companding), of tape, or of a spring.
* **Guitar source and DI recordings.** The guitar model expects the
  pickup's own voltage. A DI recording already carries the pickup's
  resonance, loaded by the DI box, so playing one through the model applies
  part of that resonance twice. The pickup values are textbook figures, not
  measurements.
* **One input, one output**, both voltages.
* **Large circuits.** The solve is dense. The whole 5E3 (12 ports) takes a
  fifth of a core at 48 kHz, before any oversampling.

## Schematic editor

`crates/robine-spice-editor` is a visual editor in the spirit of LiveSPICE:
draw a circuit, and play through it while drawing. It is one program in
three forms, a standalone application, a CLAP plugin and a VST3 plugin, built
with [iced](https://iced.rs) on [nice-plug](https://codeberg.org/RustAudio/nice-plug).

```sh
make editor SCHEMATIC="crates/robine-spice-schematic/tests/fixtures/Big Muff Pi.schx" OVERSAMPLING=4
make plugins        # target/bundled/robine-spice-editor.clap and .vst3
make validate       # clap-validator and pluginval on the bundles
```

* **Files** are LiveSPICE's `.schx`, read and written back byte for byte
  (`crates/robine-spice-schematic`), so schematics go both ways between the
  two programs.
* **Opening and saving** go through the system's file dialog; a path can
  also be typed and opened with Enter.
* **Drawing**: pick a component in the palette and click to drop it (`R`
  turns it); `W` draws wires, bent once at most; in `Select` (`S`), click to
  pick, drag to move, `R` and `F` turn and mirror, `Delete` removes; the
  right button, or the left one with Alt, moves the view, the wheel zooms;
  undo and redo with the usual keys. A terminal no wire reaches is red.
* **Several at once**: drag a box over the background to pick what lies
  whole inside it, Shift-click to add or take away, Cmd/Ctrl+A for
  everything. What is picked moves together, turns around its middle,
  mirrors top to bottom and is removed together, in one step of undo.
* **Playing**: every edit converts the schematic to a netlist and builds the
  circuit off the audio thread, which swaps it in between two blocks; a
  schematic that does not build leaves the last good circuit playing and
  says why in the status line. The circuit's potentiometers appear as
  sliders, with input and output levels and an oscilloscope of the output.
* **Oversampling**: the circuit runs at 1, 2, 4 or 8 times the host's rate,
  between linear-phase half-band filters that, for a host at 48 kHz or
  above, keep 20 kHz within 0.01 dB and take what would fold back down by
  more than 90 dB. It costs that many times the CPU, and 37, 44 or 47
  samples of delay, which the host is told. The choice is saved with the
  project.
* **Oscillators**: a voltage source whose value is a sine as LiveSPICE
  writes one, `2*Sin[2*Pi*5*t] V`, possibly on an offset, becomes one.
* **In a host**: the schematic is saved with the project. Twelve generic
  parameters, `Control 1` to `Control 12`, move the circuit's first twelve
  controls and can be automated; which control each one moves depends on the
  circuit, since a host wants a fixed list.

Checked: clap-validator passes the CLAP (34 tests, none failed) and
pluginval passes the VST3 at strictness 5, including opening the editor
while audio runs, with no circuit at 1x, the Distortion + at 8x, the Big
Muff at 4x and the Fender 5E3 at 2x. The editing operations, the mouse
hit-testing and the oversampling filters are covered by tests. Not checked:
a session in an actual DAW, the drawing gestures and the file dialog by
hand, and what a host does when the oversampling, hence the delay, changes
while it plays.

Known gaps: labels that overlap in dense schematics, no copy and paste, and
what LiveSPICE's file format has no component for is not in the palette: a
MOSFET, a delay line, an oscillator other than a sine or with a frequency
control. Those are for netlists.

## Tools

The schematic converter, the comparison with ngspice, the benchmarks and the
measures used to judge whether two renders sound alike live in
[robine-wavelab](https://github.com/bailleul-dev/robine-wavelab), expected
next to this repository:

```sh
cd ../robine-wavelab
make build            # spice-lab, nam-lab and wavelab
make spice-compare    # robine-spice vs ngspice (needs ngspice on PATH)
make spice-survey     # every circuit: speed, solver health, distance from ngspice
make spice-bench      # throughput table
make spice-listen     # every circuit rendered to out/listen/spice
make judge REF=../robine-spice/circuits/a.cir CAND=../robine-spice/circuits/b.cir
```

This repository holds the library, its tests and the circuits; nothing here
needs the tools, ngspice included, to build or to pass its tests.

## Repository layout

```
crates/robine-spice/            the engine (no dependencies)
  tests/fixtures/               test signals and ngspice output for the reference circuits
crates/robine-spice-schematic/  LiveSPICE schematics: model, reading, writing, symbols, netlist
crates/robine-spice-editor/     the schematic editor: standalone, CLAP, VST3
circuits/               57 netlists, 45 of them converted from LiveSPICE, with their measurements (circuits/README.md)
```

## Getting started

```sh
make test       # format, lint, unit + analytic + golden + allocation tests, docs
```

## AI usage

This project was built with intensive use of an AI coding agent (Claude
Code), directed and reviewed by the maintainer, and verified against
ngspice. The details are recorded in [`aidecl.yaml`](aidecl.yaml) following
the [AI Declaration Format](https://ai-declaration.org/); `make
aidecl-check` validates it.

## License

MIT. The netlists in `circuits/` are converted from LiveSPICE's example
schematics (MIT, Dillon Sharlet). ngspice is used as an external program and
is not distributed here.
