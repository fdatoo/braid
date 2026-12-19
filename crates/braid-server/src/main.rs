//! Wires the Braid executable.

mod upgrade;

use braid_server::Command;
use rt_tokio::Executor;
use std::{error::Error, path::Path, process::ExitCode};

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
        Ok(Command::UpgradePlan { data }) => match plan_upgrade(&data) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprint!("braid: {error}");
                let mut cause = error.source();
                while let Some(error) = cause {
                    eprint!(": {error}");
                    cause = error.source();
                }
                eprintln!();
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("braid: {error}");
            eprintln!(
                "usage: braid --version | braid serve --data PATH [--config PATH] | \
                 braid upgrade --plan --data PATH"
            );
            ExitCode::FAILURE
        }
    }
}

fn plan_upgrade(data: &Path) -> Result<(), Box<dyn Error>> {
    let executor = Executor::new()?;
    executor.block_on(upgrade::plan(&executor.handle(), data))?;
    Ok(())
}
