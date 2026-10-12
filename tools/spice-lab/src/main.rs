mod commands;
mod judge;
mod ngspice;
mod null;
mod perceptual;
mod schx;
mod signal;
mod wav;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

/// Tools around robine-spice: schematic conversion, comparison against
/// ngspice, benchmarks. Always run from a release build.
#[derive(Parser)]
#[command(name = "spice-lab", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert a LiveSPICE schematic (.schx) to a netlist.
    Convert(commands::ConvertArgs),
    /// Describe a netlist: size, controls, warnings, operating point.
    Inspect(commands::InspectArgs),
    /// Render a WAV through a circuit.
    Render(commands::RenderArgs),
    /// Compare robine-spice against ngspice on the same circuit and signal.
    Compare(commands::CompareArgs),
    /// Throughput of a circuit and cost of moving a control.
    Bench(commands::BenchArgs),
    /// Write the probe signal that `judge` knows how to read.
    Probe(commands::ProbeArgs),
    /// Judge whether two renders of the probe come from devices that behave alike.
    Judge(commands::JudgeArgs),
    /// Subtract one render from another and describe what is left.
    Null(commands::NullArgs),
    /// Run every circuit of a directory and compare each with ngspice.
    Survey(commands::SurveyArgs),
    /// Write golden fixtures (input and ngspice output) for `cargo test`.
    Golden(commands::GoldenArgs),
}

fn main() -> ExitCode {
    if cfg!(debug_assertions) {
        eprintln!(
            "warning: spice-lab is a debug build; timings and real-time claims are meaningless"
        );
    }
    let result = match Cli::parse().command {
        Command::Convert(a) => commands::convert(a),
        Command::Inspect(a) => commands::inspect(a),
        Command::Render(a) => commands::render(a),
        Command::Compare(a) => commands::compare(a),
        Command::Bench(a) => commands::bench(a),
        Command::Probe(a) => commands::probe(a),
        Command::Judge(a) => commands::judge(a),
        Command::Null(a) => commands::null(a),
        Command::Survey(a) => commands::survey(a),
        Command::Golden(a) => commands::golden(a),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}
