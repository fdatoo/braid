//! Wires the Braid executable and the `braid serve` command.

fn main() {
    if std::env::args_os().nth(1).as_deref() == Some("--version".as_ref()) {
        println!("braid {}", env!("CARGO_PKG_VERSION"));
    }
}
