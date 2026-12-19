use std::{
    io::{self, Write},
    path::Path,
    process::{Command, ExitCode, Stdio},
};

pub(crate) fn run() -> ExitCode {
    match generate() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("OpenAPI generation failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn generate() -> io::Result<()> {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    let document = braid_api::openapi::render().map_err(io::Error::other)?;
    let mut generator = Command::new("pnpm")
        .args(["--filter", "braid-openapi", "run", "generate"])
        .current_dir(web)
        .stdin(Stdio::piped())
        .spawn()?;
    let sent = generator
        .stdin
        .take()
        .expect("the generator's stdin was piped")
        .write_all(document.as_bytes());
    let status = generator.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "the TypeScript generator exited with {status}; run pnpm install --frozen-lockfile in web first"
        )));
    }
    sent
}
