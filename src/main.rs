//! Talks to a running KiCad over its API, for programs that would rather not
//! speak protobuf over a socket of NNG. It reads one request per line from stdin
//! and answers each with one line on stdout, both JSON. `README.md` lists them.
//!
//! It never opens a file of KiCad.

#![forbid(unsafe_code)]

mod board;
mod copper;
#[cfg(test)]
mod fake;
mod footprint;
mod messages;
mod open_board;
mod open_schematic;
mod print;
mod serve;
mod session;
mod transport;
mod wire;

use std::io;
use std::process::ExitCode;

const USAGE: &str = "\
Reads one request per line from stdin and answers each on stdout, both JSON.
It ends when stdin does. README.md lists the requests:
https://github.com/railcraft-tech/pcbcraft-kicad-bridge

  --version  Print the version
  --help     Print this text";

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--version" | "-V") => {
            println!("pcbcraft-kicad-bridge {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("unknown argument '{other}'\n\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    match serve::serve(io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("pcbcraft-kicad-bridge: {err}");
            ExitCode::FAILURE
        }
    }
}
