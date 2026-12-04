//! `pigment` command-line interface.
#![forbid(unsafe_code)]

use pigment::{Error, Limits, Sandbox, eval, script_from_bytes, script_too_long};
use std::io::Read;
use std::process::ExitCode;

const USAGE: &str = "usage: pigment eval (<script.pig> | -e <script> | -) [--root <dir>]...

  Runs a Pigment script as one transaction and prints a short report.
  --root <dir>  allow file access below <dir> (repeatable; default: current dir).
                Relative paths in the script resolve against the first root.

exit codes: 0 ok, 1 script or I/O error (the last line says what was written:
            \"(nothing written)\" or \"(partial write: ...)\"), 2 usage error,
            3 a check failed (nothing written)";

fn usage_error(msg: &str) -> ExitCode {
    eprintln!("pigment: {msg}\n\n{USAGE}");
    ExitCode::from(2)
}

fn report_error(e: &Error) -> ExitCode {
    println!("{e}\n{}", e.disk_state());
    ExitCode::from(e.exit_code())
}

fn main() -> ExitCode {
    let mut args = Vec::new();
    for a in std::env::args_os().skip(1) {
        match a.into_string() {
            Ok(s) => args.push(s),
            Err(a) => return usage_error(&format!("argument {a:?} is not valid UTF-8")),
        }
    }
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
    // Kernels split work into fixed row bands, so the thread count never changes output.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(pigment_core::par::THREAD_CAP);
    let limits = Limits { max_threads: threads, ..Limits::default() };
    let bytes = match (kind, value) {
        ("inline", s) => s.as_bytes().to_vec(),
        (_, "-") => {
            let mut b = Vec::new();
            if let Err(e) = std::io::stdin().take(limits.max_script_bytes as u64 + 1).read_to_end(&mut b) {
                return usage_error(&format!("reading stdin: {}", pigment_io::io_msg(&e)));
            }
            b
        }
        // The script file must exist inside a root (exit 2 if not); its size and encoding are
        // script errors (exit 1), the same as for -e and stdin.
        (_, path) => match sandbox.read_file(path, limits.max_script_bytes as u64 + 1, "max_script_bytes") {
            Ok(b) => b,
            Err(e) if e.contains("(limit max_script_bytes)") => return report_error(&script_too_long(&limits)),
            Err(e) => return usage_error(&e),
        },
    };
    let script = match script_from_bytes(bytes, &limits) {
        Ok(s) => s,
        Err(e) => return report_error(&e),
    };
    match eval(&script, &sandbox, &limits) {
        Ok(report) => {
            print!("{report}");
            ExitCode::SUCCESS
        }
        Err(e) => report_error(&e),
    }
}
