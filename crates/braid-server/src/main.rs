//! Wires the Braid executable.

mod upgrade;

use braid_server::{Command, FlagsCommand};
use rt_tokio::Executor;
use std::{error::Error, path::Path, process::ExitCode};

fn main() -> ExitCode {
    match Command::parse(std::env::args_os().skip(1)) {
        Ok(Command::Version) => {
            println!("braid {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Serve(options)) => run_server(&options),
        Ok(Command::UpgradePlan { data }) => report(plan_upgrade(&data)),
        Ok(Command::AdminAudit(data)) => {
            report(braid_cli::admin_audit(&data, std::io::stdout().lock()))
        }
        Ok(Command::AdminFlags { data, command }) => run_flags(&data, command),
        Err(error) => {
            eprintln!("braid: {error}");
            eprintln!(
                "usage: braid --version | braid serve --data PATH [--config PATH] | \
                 braid upgrade --plan --data PATH | braid admin audit --data PATH | \
                 braid admin flags list --data PATH | \
                 braid admin flags set NAME on|off --data PATH"
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_flags(data: &Path, command: FlagsCommand) -> ExitCode {
    report(braid_server::admin_flags(
        data,
        command,
        std::io::stdout().lock(),
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn run_flags(_: &Path, _: FlagsCommand) -> ExitCode {
    eprintln!("braid: admin flags is unavailable on this platform");
    ExitCode::FAILURE
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_server(options: &braid_server::ServeOptions) -> ExitCode {
    tracing_subscriber::fmt()
        .json()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .init();
    match braid_server::serve(options, &mut std::io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // The tagged error is sanitized. Do not walk arbitrary sources
            // into the logs, including SQLite errors and I/O path values.
            tracing::error!(%error, "Server stopped with an error");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn run_server(_: &braid_server::ServeOptions) -> ExitCode {
    eprintln!("braid: serve is unavailable on this platform");
    ExitCode::FAILURE
}

fn report(result: Result<(), Box<dyn Error>>) -> ExitCode {
    let Err(error) = result else {
        return ExitCode::SUCCESS;
    };
    eprint!("braid: {error}");
    let mut cause = error.source();
    while let Some(error) = cause {
        eprint!(": {error}");
        cause = error.source();
    }
    eprintln!();
    ExitCode::FAILURE
}

fn plan_upgrade(data: &Path) -> Result<(), Box<dyn Error>> {
    let executor = Executor::new()?;
    executor.block_on(upgrade::plan(&executor.handle(), data))?;
    Ok(())
}
