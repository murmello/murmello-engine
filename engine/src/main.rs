//! `murmello-engine`, installed as `murmello`: the engine's one program.
//!
//! `murmello engine <command>` runs and operates the engine (`command::engine`). `murmello-engine hold <dir> <socket>`
//! is a terminal's holder (`terminals`), started by the engine. Anything else is the command line's (`cli/`), which
//! this program hands over to (`command::command_line`).

use std::ffi::OsString;
use std::process::ExitCode;

use murmello_engine::{command, terminals};

fn main() -> ExitCode {
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    match arguments.first().and_then(|first| first.to_str()) {
        Some("engine") => command::engine(&arguments[1..]),
        Some("hold") => {
            if let [_, dir, socket] = arguments.as_slice() {
                terminals::hold_main(std::path::Path::new(dir), std::path::Path::new(socket))
            } else {
                eprintln!("murmello-engine: hold takes a terminal's folder and its socket");
                ExitCode::from(2)
            }
        }
        Some("--version" | "-V" | "version") => {
            println!("{}", command::version());
            ExitCode::SUCCESS
        }
        _ => command::command_line(&arguments),
    }
}
