//! Developer commands for the Braid workspace.

mod openapi;
mod sim;

use std::{env, process::ExitCode};

const USAGE: &str = "Usage: cargo xtask <command>\n  sim      Replay a simulator workload\n  openapi  Regenerate the OpenAPI document and TypeScript client types";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match args.next().as_deref().and_then(|arg| arg.to_str()) {
        Some("sim") => sim::run(&args.collect::<Vec<_>>()),
        Some("openapi") if args.next().is_none() => openapi::run(),
        Some("--help" | "-h") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
