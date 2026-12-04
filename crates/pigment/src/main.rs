//! `pigment` command-line interface.
#![forbid(unsafe_code)]

use pigment::{BatchFile, Error, Limits, Report, Sandbox, Session, eval, plan_batch, run_batch};
use pigment::{script_from_bytes, script_too_long};
use pigment_core::par::THREAD_CAP;
use std::io::{Read, Write};
use std::process::ExitCode;

const USAGE: &str = "usage: pigment eval (<script.pig> | -e <script> | -) [--root <dir>]... [--threads <n>]
                    [--each <pattern> [--out <path>]]

  Runs a Pigment script as one transaction and prints a short report.
  --root <dir>      allow file access below <dir> (repeatable; default: current dir).
                    Relative paths in the script resolve against the first root.
  --threads <n>     threads for image kernels, 1..16 (default: CPU cores, at most 16).
                    Files and reports are the same for every n.
  --each <pattern>  run the script once per matching file, e.g. --each \"pages/*.png\"
                    (* and ? in the file name only; quote the pattern). The script reads
                    the file with load(input()). Each file is its own transaction.
  --out <path>      where each file's result goes, e.g. --out \"out/{stem}.png\"; {stem}
                    is the input's name without its extension. The script writes it with
                    save(output()) and may save nothing else.

exit codes: 0 ok, 1 script or I/O error (the last line says what was written:
            \"(nothing written)\" or \"(partial write: ...)\"), 2 usage error,
            3 a check failed (nothing written).
  --each: 0 every file ok, 1 any file had a script or I/O error, 3 only checks failed;
          files that succeeded are written either way. The last line counts them.";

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
    // (kind, value); kind "after_each" is a plain file argument right after the --each pattern
    // (or after another such argument): where an unquoted pattern's matches land.
    let mut sources: Vec<(&str, &str)> = Vec::new();
    let (mut each, mut out, mut threads) = (None, None, None);
    let mut after_each = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let was_after_each = std::mem::replace(&mut after_each, false);
        match a.as_str() {
            "--root" => match it.next() {
                Some(r) => roots.push(r.clone()),
                None => return usage_error("--root needs a directory"),
            },
            "-e" => match it.next() {
                Some(s) => sources.push(("inline", s)),
                None => return usage_error("-e needs a script"),
            },
            "--each" => match it.next() {
                _ if each.is_some() => return usage_error("--each given twice"),
                Some(p) => {
                    each = Some(p.as_str());
                    after_each = true;
                }
                None => return usage_error("--each needs a pattern, e.g. --each \"pages/*.png\""),
            },
            "--out" => match it.next() {
                _ if out.is_some() => return usage_error("--out given twice"),
                Some(p) => out = Some(p.as_str()),
                None => return usage_error("--out needs a path, e.g. --out \"out/{stem}.png\""),
            },
            "--threads" => match it.next() {
                _ if threads.is_some() => return usage_error("--threads given twice"),
                Some(t) => match t.parse::<usize>() {
                    Ok(n) if (1..=THREAD_CAP).contains(&n) => threads = Some(n),
                    _ => return usage_error(&format!("--threads must be 1..{THREAD_CAP}, got {t}")),
                },
                None => return usage_error(&format!("--threads needs a number 1..{THREAD_CAP}")),
            },
            s if s.starts_with("--") => return usage_error(&format!("unknown option '{s}'")),
            "-" => sources.push(("file", "-")),
            s if was_after_each => {
                sources.push(("after_each", s));
                after_each = true;
            }
            s => sources.push(("file", s)),
        }
    }
    if sources.len() > 1 {
        // `--each pages/*.png` without quotes: the shell passes every match as an argument, so
        // the pattern has no wildcard left and the other matches follow it.
        let expanded = each.is_some_and(|p| !p.contains(['*', '?']));
        let extra = sources[1..].iter().chain(&sources[..1]).find(|&&(kind, _)| kind == "after_each");
        if let (true, Some((_, v))) = (expanded, extra) {
            return usage_error(&format!(
                "extra argument '{v}'; quote the --each pattern so the shell does not expand it"
            ));
        }
        return usage_error("give exactly one script");
    }
    if out.is_some() && each.is_none() {
        return usage_error("--out works only with --each, e.g. --each \"pages/*.png\" --out \"out/{stem}.png\"");
    }
    let Some(&(kind, value)) = sources.first() else {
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
    let threads =
        threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()).min(THREAD_CAP));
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
    let Some(pattern) = each else {
        return match eval(&script, &sandbox, &limits) {
            Ok(report) => {
                print!("{report}");
                ExitCode::SUCCESS
            }
            Err(e) => report_error(&e),
        };
    };
    let files = match plan_batch(&sandbox, pattern, out, &limits) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("pigment: {e}");
            return ExitCode::from(2);
        }
    };
    // Each file's report is printed as soon as it is done. If stdout breaks, the batch stops
    // after the current file.
    let mut w = std::io::stdout().lock();
    let mut broken = false;
    let res = run_batch(&script, &sandbox, &limits, &Session::default(), &files, |f, res| {
        broken = w.write_all(file_text(f, res).as_bytes()).and_then(|_| w.flush()).is_err();
        !broken
    });
    match res {
        Err(e) => {
            let _ = writeln!(w, "{e}\n{}", e.disk_state());
            ExitCode::from(e.exit_code())
        }
        Ok(_) if broken => ExitCode::from(1),
        Ok(sum) => match writeln!(w, "{}", sum.line()).and_then(|_| w.flush()) {
            Ok(()) => ExitCode::from(sum.exit_code()),
            Err(_) => ExitCode::from(1),
        },
    }
}

/// One file of a batch: `file <input> -> <output>`, then its report or error.
fn file_text(f: &BatchFile, res: &Result<Report, Error>) -> String {
    let head = format!("{}\n", f.header());
    match res {
        Ok(r) => format!("{head}{r}"),
        Err(e) => format!("{head}{e}\n{}\n", e.disk_state()),
    }
}
