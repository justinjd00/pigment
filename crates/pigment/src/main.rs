//! `pigment` command-line interface.
#![forbid(unsafe_code)]

use pigment::{Limits, Sandbox, eval};
use std::io::Read;
use std::process::ExitCode;

const USAGE: &str = "usage: pigment eval (<script.pig> | -e <script> | -) [--root <dir>]...

  Runs a Pigment script as one transaction and prints a short report.
  --root <dir>  allow file access below <dir> (repeatable; default: current dir).
                Relative paths in the script resolve against the first root.

exit codes: 0 ok, 1 script or I/O error (nothing written), 2 usage error";

fn usage_error(msg: &str) -> ExitCode {
    eprintln!("pigment: {msg}\n\n{USAGE}");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("eval") => cmd_eval(&args[1..]),
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("-V" | "--version") => {
            println!("pigment {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some(other) => usage_error(&format!("unknown command '{other}'")),
        None => usage_error("missing command"),
    }
}

fn cmd_eval(args: &[String]) -> ExitCode {
    let mut roots = Vec::new();
    let mut source: Option<(&str, &str)> = None; // (kind, value)
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--root" => match it.next() {
                Some(r) => roots.push(r.clone()),
                None => return usage_error("--root needs a directory"),
            },
            "-e" => match it.next() {
                Some(s) if source.is_none() => source = Some(("inline", s)),
                Some(_) => return usage_error("give exactly one script"),
                None => return usage_error("-e needs a script"),
            },
            s if s.starts_with("--") => return usage_error(&format!("unknown option '{s}'")),
            s if source.is_none() => source = Some(("file", s)),
            _ => return usage_error("give exactly one script"),
        }
    }
    let Some((kind, value)) = source else {
        return usage_error("missing script");
    };
    if roots.is_empty() {
        roots.push(".".to_string());
    }
    let sandbox = match Sandbox::new(&roots) {
        Ok(s) => s,
        Err(e) => return usage_error(&e),
    };
    let limits = Limits::default();
    let script = match (kind, value) {
        ("inline", s) => s.to_string(),
        (_, "-") => {
            let mut s = String::new();
            if let Err(e) = std::io::stdin().take(limits.max_script_bytes as u64 + 1).read_to_string(&mut s) {
                return usage_error(&format!("reading stdin: {e}"));
            }
            s
        }
        (_, path) => match sandbox.read_file(path, limits.max_script_bytes as u64) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => return usage_error(&format!("{path}: script is not UTF-8")),
            },
            Err(e) => return usage_error(&e),
        },
    };
    match eval(&script, &sandbox, &limits) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("{e}\n(nothing written)");
            ExitCode::from(e.exit_code())
        }
    }
}
