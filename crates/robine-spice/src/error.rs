use std::fmt;

/// Everything that can go wrong while reading a netlist or building a
/// [`Processor`](crate::Processor). Nothing on the audio path returns errors.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The netlist file could not be read.
    Io(String),
    /// A netlist line could not be understood. `line` is 1-based.
    Parse {
        /// 1-based line number in the netlist text.
        line: usize,
        /// What was wrong with it.
        message: String,
    },
    /// The netlist is well formed but describes something this crate does
    /// not simulate, or is missing an input or an output.
    Unsupported(String),
    /// The circuit equations have no unique solution, typically a node with
    /// no DC path to ground or a loop of voltage sources.
    Singular(String),
    /// No DC operating point was found for the circuit.
    NoOperatingPoint,
    /// The sample rate is not a positive finite number.
    InvalidSampleRate(f64),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(m) => write!(f, "{m}"),
            Error::Parse { line, message } => write!(f, "netlist line {line}: {message}"),
            Error::Unsupported(m) => write!(f, "unsupported circuit: {m}"),
            Error::Singular(m) => write!(f, "singular circuit: {m}"),
            Error::NoOperatingPoint => write!(f, "no DC operating point found"),
            Error::InvalidSampleRate(r) => write!(f, "invalid sample rate {r}"),
        }
    }
}

impl std::error::Error for Error {}
