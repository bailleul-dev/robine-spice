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
//! | `D<name> anode cathode <model>` | diode, `.model <m> D(IS= N=)` |
//! | `Q<name> c b e <model>` | transistor, `.model <m> NPN\|PNP(IS= BF= BR=)` |
//! | `X<name> nodes... <subckt>` | subcircuit instance, `.subckt <s> ports...` / `.ends` |
//! | `P<name> high wiper low <ohms> [taper=lin\|log\|antilog] [pos=0..1]` | potentiometer |
//! | `.input <vsource>` | the source the audio drives (default `Vin`) |
//! | `.output <node> [<ref>]` | where the output is read (default `out`) |
//!
//! `P`, `.input` and `.output` are the only extensions. A variable resistor
//! is a potentiometer with its wiper tied to one end. Op-amps are
//! subcircuits built from the cards above (see `circuits/` in the
//! repository). Devices follow SPICE's equations at 27 °C with only the
//! parameters listed; other model parameters are reported by
//! [`Circuit::warnings`] and ignored.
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

pub use circuit::Circuit;
pub use error::Error;
pub use netlist::Taper;
pub use solver::{Control, Integration, Processor, SolverStats};
