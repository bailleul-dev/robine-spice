//! # robine-spice
//!
//! Real-time simulation of analog audio circuits described by a SPICE
//! netlist: allocation-free on the audio path, audio-driver-agnostic, no
//! dependencies.
//!
//! ```
//! use robine_spice::Circuit;
//!
//! // A diode clipper. The first line of a SPICE deck is its title.
//! let circuit = Circuit::parse(
//!     "Diode clipper
//!      Vin in 0
//!      R1 in out 2.2k
//!      C1 out 0 10n
//!      D1 out 0 d1n914
//!      D2 0 out d1n914
//!      PLevel out wiper 0 100k taper=log pos=0.8
//!      .model d1n914 D(IS=2.52n N=1.752)
//!      .input Vin
//!      .output wiper",
//! )?;                                            // parse once, off the audio thread
//! let mut fx = circuit.build(48_000.0)?;         // reduce the equations, find the operating point
//!
//! // Real-time safe from here: no allocation, no locks, any block length.
//! let input = vec![0.5f32; 128];
//! let mut output = vec![0.0f32; 128];
//! fx.process(&input, &mut output);               // 1.0 is one volt
//! fx.set_control(fx.control_index("Level").unwrap(), 0.3);
//! fx.reset();                                    // back to the operating point
//! # Ok::<(), robine_spice::Error>(())
//! ```
//!
//! ## Netlist dialect
//!
//! Standard SPICE syntax: first line is the title, `*` starts a comment
//! line, `;` a trailing comment, `+` continues the previous line, names are
//! case-insensitive, numbers take the usual suffixes (`f p n u m k meg g
//! t`), node `0` (or `gnd`) is ground.
//!
//! | card | meaning |
//! |------|---------|
//! | `R<name> a b <ohms>` | resistor |
//! | `C<name> a b <farads>` | capacitor |
//! | `L<name> a b <henries>` | inductor |
//! | `V<name> + - [DC] <volts>` | DC voltage source |
//! | `I<name> + - [DC] <amps>` | DC current source |
//! | `G<name> + - c+ c- <siemens>` | voltage-controlled current source |
//! | `E<name> + - c+ c- <gain>` | voltage-controlled voltage source |
//! | `F<name> + - <vsource> <gain>` | current-controlled current source |
//! | `D<name> anode cathode <model>` | diode, `.model <m> D(IS= N=)` |
//! | `Q<name> c b e <model>` | bipolar transistor, `.model <m> NPN\|PNP(IS= BF= BR=)` |
//! | `J<name> d g s <model>` | JFET, `.model <m> NJF\|PJF(VTO= BETA= LAMBDA= IS=)` |
//! | `U<name> plate grid cathode <model>` | triode, `.model <m> DZTRIODE(G= MU= GAMMA= C= GG= XI= CG= IG0=)` or `CLTRIODE(MU= K=)` |
//! | `U<name> plate grid screen cathode <model>` | pentode, `.model <m> PENTODE(MU= EX= KG1= KG2= KP= KVB= RGK= VG= KN=)` |
//! | `X<name> nodes... <subckt>` | subcircuit instance, `.subckt <s> ports...` / `.ends` |
//! | `P<name> high wiper low <ohms> [taper=lin\|log\|antilog] [pos=0..1]` | potentiometer |
//! | `A<name> + - c+ c- delay=<seconds>` | delay line: a source repeating the control voltage later |
//! | `A<name> + - c+ c- min=<s> max=<s> [pos=0..1]` | the same, its delay time being a control |
//! | `.input <vsource>` | the source the audio drives (default `Vin`) |
//! | `.output <node> [<ref>]` | where the output is read (default `out`) |
//!
//! `P`, `U`, `A`, `.input` and `.output` are the extensions. Potentiometers
//! (or delay times) given the same `gang=<name>` form one control of that
//! name, as the sections of a multi-gang pot do. A variable
//! resistor is a potentiometer with its wiper tied to one end. An ideal
//! transformer is an `E` and an `F` around a zero-volt sense source, and
//! op-amps are subcircuits built from the cards above (see `circuits/` in
//! the repository for both).
//!
//! Semiconductors follow SPICE's equations at 27 °C with only the
//! parameters listed; other model parameters are reported by
//! [`Circuit::warnings`] and ignored. SPICE has no vacuum tubes, so those
//! come with three models of their own:
//!
//! * `DZTRIODE`: Dempwolf and Zölzer's triode (DAFx-11), which includes
//!   grid current; the defaults are their 12AX7;
//! * `CLTRIODE`: the Child-Langmuir three-halves law, no grid current;
//! * `PENTODE`: Koren's pentode, with a grid that conducts through `RGK`
//!   above `VG` after a knee `KN` volts wide; the defaults are a 6V6.
//!
//! A delay line (`A`) is what a circuit simulator cannot draw: the bucket
//! brigade of an analog delay, a tape loop, the path through a spring or a
//! plate. It is ideal and takes nothing from the circuit: it reads a
//! voltage and gives it back later, at least one sample later. Everything
//! around it, the filters, the feedback, the stage that saturates when the
//! repeats run away, is circuit like the rest. A delay time that is a
//! control glides to its new value, bending the pitch of what is in the
//! line as tape and bucket brigades do.
//!
//! [`Circuit::to_spice`] writes tubes as behavioural sources, so that a
//! netlist with tubes can still be checked against a SPICE simulator.
//!
//! ## What drives the input
//!
//! The netlist's input is an ideal voltage source. [`Circuit::with_source`]
//! puts a [`Source`] in front of it: the output resistance of a buffer, or
//! a passive [`Guitar`] (pickup, tone, volume, cable), whose two controls
//! then appear among the circuit's own. A fuzz does not sound the same
//! behind a buffer and behind a pickup, and only the second cleans up when
//! the guitar's volume is rolled back.
//!
//! The crate does no resampling. A nonlinear circuit aliases, so run the
//! processor at a multiple of the host rate when that matters: it accepts
//! any sample rate, and its accuracy improves with the rate (trapezoidal
//! integration, second order).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod circuit;
mod device;
mod error;
mod linalg;
mod netlist;
mod solver;
mod source;

pub use circuit::Circuit;
pub use error::Error;
pub use netlist::Taper;
pub use solver::{Control, ControlKind, Integration, Processor, SolverStats};
pub use source::{Guitar, Source};
