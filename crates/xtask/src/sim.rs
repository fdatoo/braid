use std::{ffi::OsString, fmt::Display, process::ExitCode};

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
    let adapter = match braid_sim::example::replay(seed) {
        Ok(report) => report,
        Err(failure) => return failed("Adapter smoke", seed, failure),
    };
    let shell = match braid_sim::shell::replay(seed) {
        Ok(report) => report,
        Err(failure) => return failed("Health and session shell", seed, failure),
    };
    for (name, report) in [
        ("Adapter smoke", adapter),
        ("Health and session shell", shell),
    ] {
        println!(
            "{name} seed {seed}: trace {:016x}, delivered: {}, dropped: {}",
            report.trace_hash(),
            report.delivered().len(),
            report.dropped().len(),
        );
    }
    ExitCode::SUCCESS
}

fn failed(name: &str, seed: u64, failure: impl Display) -> ExitCode {
    eprintln!("{name}: {failure}");
    eprintln!("Replay: cargo xtask sim --seed {seed}");
    ExitCode::FAILURE
}
