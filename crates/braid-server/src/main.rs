//! Wires the Braid executable and the `braid serve` command.

use braid_server::Command;
use std::process::ExitCode;

fn main() -> ExitCode {
    match Command::parse(std::env::args_os().skip(1)) {
        Ok(Command::Version) => {
            println!("braid {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Serve(_)) => {
            // Serving must not mutate the data directory until storage
            // initialization and the real listener lifecycle are wired.
            eprintln!("braid: serve is not available in this build");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("braid: {error}");
            eprintln!("usage: braid --version | braid serve --data PATH [--config PATH]");
            ExitCode::FAILURE
        }
    }
}
