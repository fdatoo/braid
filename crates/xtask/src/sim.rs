use std::{ffi::OsString, process::ExitCode};

const USAGE: &str = "Usage: cargo xtask sim --seed <unsigned 64-bit integer>";

pub(crate) fn run(args: &[OsString]) -> ExitCode {
    let seed = match args {
        [help] if help == "--help" || help == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [flag, value] if flag == "--seed" => value.to_str().and_then(|value| value.parse().ok()),
        _ => None,
    };
    let Some(seed) = seed else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match braid_sim::example::replay(seed) {
        Ok(report) => {
            println!(
                "Adapter smoke seed {seed}: trace {:016x}, delivered: {}, dropped: {} (M0 handlers pending)",
                report.trace_hash(),
                report.delivered().len(),
                report.dropped().len(),
            );
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("{failure}");
            eprintln!("Replay: cargo xtask sim --seed {seed}");
            ExitCode::FAILURE
        }
    }
}
