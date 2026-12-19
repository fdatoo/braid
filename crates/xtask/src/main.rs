//! Developer commands for the Braid workspace.

mod sim;

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("sim") => sim::run(&args.collect::<Vec<_>>()),
        Some("--help" | "-h") => {
            println!("Usage: cargo xtask <command>\n  sim    Replay a simulator workload");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("Usage: cargo xtask <command>\n  sim    Replay a simulator workload");
            ExitCode::from(2)
        }
    }
}
