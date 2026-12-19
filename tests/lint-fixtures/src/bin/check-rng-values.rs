//! Finds ambient RNG identifiers in Rust tokens, including value positions.

use std::fs;
use std::io::{self, BufWriter, Read, Write};

use proc_macro2::{TokenStream, TokenTree};

fn main() -> io::Result<()> {
    let mut paths = String::new();
    io::stdin().read_to_string(&mut paths)?;
    let mut out = BufWriter::new(io::stdout().lock());
    for path in paths.split_terminator('\0') {
        let source = fs::read_to_string(path)
            .map_err(|error| io::Error::new(error.kind(), format!("{path}: {error}")))?;
        let tokens = source
            .parse()
            .map_err(|error| io::Error::other(format!("{path}: {error}")))?;
        check(tokens, path, &mut out)?;
    }
    out.flush()
}

fn check(tokens: TokenStream, path: &str, out: &mut impl Write) -> io::Result<()> {
    for token in tokens {
        match token {
            TokenTree::Group(group) => check(group.stream(), path, out)?,
            TokenTree::Ident(ident) => {
                let name = ident.to_string();
                let name = name.strip_prefix("r#").unwrap_or(&name);
                if matches!(name, "OsRng" | "SysRng") {
                    writeln!(out, "{path}\t{}\t{name}", ident.span().start().line)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
