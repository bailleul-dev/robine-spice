# robine-spice

![AI Declaration Format](https://img.shields.io/badge/AI_Declaration_Format-validated-blue)

Real-time simulation of analog audio circuits described by a SPICE netlist,
as a small Rust library: allocation-free on the audio path,
audio-driver-agnostic, no dependencies. It is the counterpart of
[robine-nam](https://github.com/bailleul-dev/robine-nam): where a NAM model
is a capture of one device at one setting, a netlist is the circuit itself,
knobs included.

It comes with the tools used to prove it against
[ngspice](https://ngspice.sourceforge.io) and to import schematics from
[LiveSPICE](https://www.livespice.org).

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

* parses a SPICE netlist: `R C L V I G E F D Q J X`, `.model`, `.subckt`,
  plus four extensions (`P` potentiometer, `U` vacuum tube, `.input`,
  `.output`); the dialect is tabulated in the crate documentation
  (`cargo doc --open`);
* reduces the circuit once, at build time, to a small state-space system
  and solves the nonlinear part of it with Newton's method for every sample;
* puts a source in front of the circuit on request: a buffer's output
  resistance, or a passive guitar whose volume and tone are then controls
  like the pedal's own;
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
   per pentode), not the number of nodes;
3. the state update and the output, another matrix product.

Potentiometers are kept outside the factored matrix as extra linear ports,
so a control move is a low-rank correction of the reduced matrices (about a
microsecond) rather than a new factorisation.

Semiconductors follow SPICE: Shockley diodes with SPICE's reverse-bias
tail, the transport form of the Ebers-Moll transistor, the level-1 JFET,
`GMIN` across every junction, 27 °C. That is what makes ngspice usable as a
reference. Only the main parameters are simulated (`IS N` for a diode, `IS
BF BR` for a transistor, `VTO BETA LAMBDA IS` for a JFET); others are
reported by `Circuit::warnings()`.

SPICE has no vacuum tubes, so those are the library's own: Dempwolf and
Zölzer's triode with grid current, a Child-Langmuir triode, and Koren's
pentode. For the comparison they are handed to ngspice as behavioural
sources carrying the same equations.

### Accuracy

`spice-lab compare` gives ngspice the same flattened circuit and the same
samples, lets it solve with a time step at least eight times finer, and
compares at every sample time. The difference is this library's
discretisation error: it must shrink as the sample rate rises, by about
12 dB per octave for a second-order rule.

All 45 circuits in [`circuits/`](circuits/README.md) are compared this way,
tube amplifiers included; that page has the table. For the two circuits the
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

`cargo test` holds five circuits (Distortion +, Big Muff, Rat, JCM800
preamp, Fender 5E3) to committed ngspice output at 192 kHz, so a regression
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
* **Components.** No MOSFETs, no time-varying sources other than the
  input, no switch that can be thrown while running. Transformers are ideal
  (add inductors around them for a real one, as the 5E3 netlist does).
  Op-amps are either subcircuits (gain stage with one pole, diode clamps to
  the rails, output resistance) or a bare high-gain source that never
  clips.
* **Device detail.** No junction capacitances, no Early effect, no
  temperature: the models are the static cores listed above.
* **Controls step.** `set_control` changes the circuit instantly; ramp the
  value from the host to avoid zipper noise.
* **Guitar source and DI recordings.** The guitar model expects the
  pickup's own voltage. A DI recording already carries the pickup's
  resonance, loaded by the DI box, so playing one through the model applies
  part of that resonance twice. The pickup values are textbook figures, not
  measurements.
* **One input, one output**, both voltages.
* **Large circuits.** The solve is dense. The whole 5E3 (12 ports) takes a
  fifth of a core at 48 kHz, before any oversampling.

## Tools

`tools/` is a separate workspace:

```sh
spice-lab convert "Big Muff Pi.schx" -o circuits/big-muff-pi.cir   # LiveSPICE schematic -> netlist
spice-lab inspect circuits/big-muff-pi.cir                         # size, controls, operating point
spice-lab render  -c circuits/big-muff-pi.cir -i di.wav -o out.wav --set Sustain=0.7
spice-lab render  -c circuits/fuzz-face.cir -i di.wav -o fuzz.wav --source single-coil --set Guitar.Volume=0.6
spice-lab render  -c circuits/dunlop-cry-baby-gcb-95.cir -i di.wav -o wah.wav --normalize --sweep Filter=0.05:0.95:1.2
spice-lab compare -c circuits/big-muff-pi.cir --peak 0.2           # against ngspice
spice-lab bench   -c circuits/big-muff-pi.cir
```

`spice-lab probe` and `spice-lab judge` answer "do these two devices behave
alike?" for anything that turns a WAV into a WAV: a circuit, a NAM capture,
a real pedal reamped. The probe is 22 seconds of steady tones at known
frequencies and levels; pass it through both devices and `judge` compares
what came out, criterion by criterion, with a tolerance on each:

| criterion | what is compared |
|-----------|------------------|
| frequency response | level of twelve small tones from 80 Hz to 7 kHz |
| dynamics | output level against input level, over 36 dB, at 220 and 880 Hz |
| harmonics | harmonics 2 to 8 of each of those tones |
| attack | the first 10 ms and the next 40 ms of a loud tone, against the settled tone |
| recovery | gain of a quiet tone 20, 100 and 500 ms after a loud burst |

Overall level is removed first and reported separately.

Those criteria only look at levels of steady tones. `spice-lab null` is the
measure that cannot miss a kind of difference, and the one meant for
iterating: it aligns two renders of the same material in time and level,
subtracts them, and rates what is left in two established ways.

* **Error-to-signal ratio (ESR)**, plain and with the `1 - 0.95 z^-1`
  pre-emphasis: the figure neural amp models are trained and reported with.
* **Noise-to-mask ratio (NMR)**: the residual set against the masking
  threshold the reference itself produces in the ear, per quarter-Bark band
  and per frame, with the ear model of the basic version of PEAQ (ITU-R
  BS.1387). Below 0 dB the difference is under the model's threshold, and
  the verdict is whether it ever rises above it. Being computed on spectra,
  it ignores a pure phase difference, which the ESR does not.

* **PEAQ grade** (`--peaq`): the objective difference grade of ITU-R
  BS.1387, from 0 (imperceptible) to -4 (very annoying), computed by
  [GstPEAQ](https://github.com/HSU-ANT/gstpeaq) on the aligned signals.
  `make peaq` fetches and builds it inside `tools/peaq`; it needs GStreamer
  (`brew install gstreamer pkgconf`). 48 kHz only.

`--json` prints one line for scripts; `--max-esr-db`, `--max-nmr-db`,
`--inaudible` and `--min-odg` turn it into a pass or fail. For scale, on a
guitar take through the Distortion +:

| difference | ESR | NMR | frames above the mask | PEAQ grade |
|------------|----:|----:|----------------------:|-----------:|
| none | | -121 dB | none | +0.20 |
| ideal supply against a real one, Drive at half | -81 dB | -85 dB | none | +0.12 |
| Drive moved from 0.500 to 0.501 | -68 dB | -62 dB | none | +0.10 |
| ideal supply against a real one, Drive at full | -55 dB | -50 dB | none | +0.16 |
| Drive moved from 0.50 to 0.51 | -48 dB | -41 dB | none | +0.10 |
| Drive moved from 0.50 to 0.55 | -33 dB | -26 dB | none | +0.01 |
| Drive moved from 0.50 to 0.60 | -26 dB | -19 dB | 0.1 % | -0.41 |
| Drive moved from 0.50 to 0.70 | -18 dB | -9 dB | 24 % | -2.04 |
| Drive moved from 0.50 to 0.85 | -10 dB | +5 dB | 89 % | -3.81 |
| a Rat instead | -3 dB | +22 dB | all of them | -3.91 |

Two readings of that table. The PEAQ grade says whether a difference is
heard, but it is flat near zero: it cannot rank two small differences, so it
is the verdict, and the ESR and NMR are the ruler to iterate with. And the
NMR computed here, an implementation of the published description of the
model (P. Kabal, "An Examination and Interpretation of ITU-R BS.1387") that
has not been run against the standard's conformance set, starts to find
frames above the mask exactly where the independent PEAQ grade leaves zero.
GstPEAQ itself is close to the standard without being certified.

`make judge REF=a.cir CAND=b.cir` runs the criteria and the null test for
two netlists.

`spice-lab survey circuits` runs every netlist of a directory and compares
each with ngspice; `tools/convert-livespice.sh` converts a whole LiveSPICE
checkout. The converter handles resistors, capacitors, inductors, diodes,
bipolar transistors, JFETs, triodes, pentodes, potentiometers, variable
resistors, both op-amps, transformers, switches, rails and constant
sources, and refuses the rest by name (9 of LiveSPICE's 52 test schematics;
the list is in `circuits/README.md`).

## Repository layout

```
crates/robine-spice/    the library (root Cargo workspace)
  tests/fixtures/       test signals and ngspice output for the reference circuits
circuits/               45 netlists, 43 of them converted from LiveSPICE, with their measurements (circuits/README.md)
tools/spice-lab/        CLI: convert, inspect, render, compare, probe, judge, null, survey, bench, golden
```

## Getting started

```sh
make test       # format, lint, unit + analytic + golden + allocation tests, docs
make tools      # builds spice-lab
make compare    # robine-spice vs ngspice (needs ngspice on PATH), exit code != 0 on mismatch
make survey     # every circuit: speed, solver health, distance from ngspice (minutes)
make bench      # throughput table
make listen     # 15 circuits rendered to target/listen (INPUT=path/to/di.wav)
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
