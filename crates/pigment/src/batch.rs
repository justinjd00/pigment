//! Batch runs: one script, run once per file that a pattern matches (`--each`). Every file is
//! its own transaction, starting from the same session; nothing carries over between files.

use crate::eval::{BatchFile, Session, fold_key, on_eval_thread, parse_script, run_stmts, target_key};
use crate::parse::Stmt;
use crate::{Error, ErrorKind, Report, clip};
use pigment_core::Limits;
use pigment_io::{Sandbox, normalize_path};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Most failed file names on the summary line.
const MAX_NAMES: usize = 20;

/// Lists the batch's files and checks everything that can be checked before a file runs: the
/// pattern, every match, the `--out` template and every output path. Any failure stops the
/// whole batch (exit 2).
pub fn plan_batch(sb: &Sandbox, pattern: &str, out: Option<&str>, l: &Limits) -> Result<Vec<BatchFile>, String> {
    if pattern.is_empty() {
        return Err("--each needs a pattern, e.g. --each \"pages/*.png\"".into());
    }
    let pattern = normalize_path(pattern);
    let inputs = sb.glob(&pattern, l.max_batch_files)?;
    if inputs.is_empty() {
        return Err(format!("--each \"{pattern}\" matched no files"));
    }
    let mut in_keys = BTreeMap::new();
    for i in &inputs {
        in_keys.insert(fold_key(&sb.resolve_read(i)?), i.clone());
    }
    let Some(out) = out else {
        return Ok(inputs.into_iter().map(|input| BatchFile { input, output: None }).collect());
    };
    let out = normalize_path(out);
    let (dir, name) = out.split_at(out.rfind('/').map_or(0, |i| i + 1));
    if let Some(chunk) = bad_placeholder(&out) {
        return Err(format!("--out \"{out}\": unknown placeholder {}; only {{stem}} is supported", clip(chunk, 40)));
    }
    if dir.contains("{stem}") {
        return Err(format!("--out \"{out}\": {{stem}} may appear only in the file name, not in a directory"));
    }
    let mut files = Vec::with_capacity(inputs.len());
    for input in inputs {
        let file_name = name.replace("{stem}", stem(input.rsplit('/').next().unwrap_or_default()));
        if matches!(file_name.as_str(), "" | "." | "..") {
            return Err(format!(
                "--out \"{out}\": for {input} the file name would be \"{file_name}\"; add an extension, \
                 e.g. --out \"out/{{stem}}.png\""
            ));
        }
        if file_name.rsplit_once('.').is_none_or(|(_, ext)| ext.is_empty()) {
            return Err(format!(
                "--out \"{out}\": for {input} the file name would be \"{}\", which has no extension; \
                 add one, e.g. --out \"out/{{stem}}.png\"",
                clip(&file_name, 60)
            ));
        }
        files.push(BatchFile { input, output: Some(format!("{dir}{file_name}")) });
    }
    let output = |f: &BatchFile| f.output.clone().unwrap_or_default();
    let template = |e: String| format!("--out \"{out}\": {e}");
    for f in &files {
        pigment_io::output_format(&output(f), None).map_err(template)?;
    }
    let mut keys = Vec::with_capacity(files.len());
    for f in &files {
        keys.push(target_key(sb, &output(f)).map_err(template)?);
    }
    let mut seen: BTreeMap<&PathBuf, usize> = BTreeMap::new();
    for (k, key) in keys.iter().enumerate() {
        if let Some(&j) = seen.get(key) {
            let (a, b) = (&files[j], &files[k]);
            if !out.contains("{stem}") {
                return Err(format!(
                    "--out \"{out}\" has no {{stem}}, so every file would be saved as {out}; \
                     use e.g. --out \"out/{{stem}}.png\""
                ));
            }
            let case = if a.output == b.output { "" } else { " (file names are compared ignoring case)" };
            return Err(format!(
                "{} and {} would both be saved as {}{case}; rename one of them or narrow --each",
                a.input,
                b.input,
                output(b)
            ));
        }
        seen.insert(key, k);
    }
    for (f, key) in files.iter().zip(&keys) {
        if let Some(input) = in_keys.get(key) {
            return Err(format!(
                "{} would overwrite the input {input}; write the outputs to another directory, \
                 e.g. --out \"out/{{stem}}.png\"",
                output(f)
            ));
        }
    }
    Ok(files)
}

/// The first brace in `out` that is not part of an exact `{stem}`, through the `}` that closes
/// it (nested braces counted), or to the end: `{st{stem}em}`, `{name}`, a stray `}`.
fn bad_placeholder(out: &str) -> Option<&str> {
    let mut i = 0;
    while let Some(j) = out[i..].find(['{', '}']) {
        let at = i + j;
        if out[at..].starts_with("{stem}") {
            i = at + "{stem}".len();
            continue;
        }
        let mut depth = 0usize;
        for (k, c) in out[at..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => continue,
            }
            if depth == 0 {
                return Some(&out[at..at + k + 1]);
            }
        }
        return Some(&out[at..]);
    }
    None
}

/// The file name without its last extension: `a.b.png` -> `a.b`. A name whose only dot is
/// the leading one (`.png`, `.hidden`) is all stem.
fn stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// A file name as batch headers and the summary show it: in double quotes if it has a space,
/// so names separated by spaces stay apart. (Names never contain `"` or control characters:
/// the sandbox and glob refuse them.)
pub(crate) fn shown(name: &str) -> Cow<'_, str> {
    if name.contains(char::is_whitespace) { Cow::Owned(format!("\"{name}\"")) } else { Cow::Borrowed(name) }
}

impl BatchFile {
    /// `file <input> -> <output>`, the line that starts this file's part of a batch report.
    pub fn header(&self) -> String {
        match &self.output {
            Some(o) => format!("file {} -> {}", shown(&self.input), shown(o)),
            None => format!("file {}", shown(&self.input)),
        }
    }
}

/// How a batch went: files that succeeded, and each failed file with its kind of error.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchSummary {
    pub ok: usize,
    pub failed: Vec<(String, ErrorKind)>,
}

impl BatchSummary {
    /// 0 if every file succeeded, 3 if only checks failed, 1 for any other failure.
    pub fn exit_code(&self) -> u8 {
        if self.failed.is_empty() {
            0
        } else if self.failed.iter().all(|(_, k)| *k == ErrorKind::Check) {
            3
        } else {
            1
        }
    }

    /// `batch 2 ok, 1 failed: pages/b.png`, naming at most 20 files.
    pub fn line(&self) -> String {
        let mut s = format!("batch {} ok, {} failed", self.ok, self.failed.len());
        if !self.failed.is_empty() {
            let names: Vec<Cow<str>> = self.failed.iter().take(MAX_NAMES).map(|(n, _)| shown(n)).collect();
            s += &format!(": {}", names.join(" "));
        }
        if self.failed.len() > MAX_NAMES {
            s += &format!(" and {} more", self.failed.len() - MAX_NAMES);
        }
        s
    }
}

/// Runs `script` once per file, one after another, each as its own transaction starting from
/// `start`. The script is parsed once; a syntax error is the `Err`, before any file runs.
/// After each file, `on_file` gets its result; returning `false` stops the batch there. A
/// file that fails, even with a panic, does not stop the others.
pub fn run_batch(
    script: &str,
    sb: &Sandbox,
    l: &Limits,
    start: &Session,
    files: &[BatchFile],
    on_file: impl FnMut(&BatchFile, &Result<Report, Error>) -> bool,
) -> Result<BatchSummary, Error> {
    run_each(script, l, files, |stmts, f| run_stmts(stmts, sb, l, start, Some(f)).map(|(r, _)| r), on_file)
}

fn run_each(
    script: &str,
    l: &Limits,
    files: &[BatchFile],
    run: impl Fn(&[Stmt], &BatchFile) -> Result<Report, Error> + Sync,
    mut on_file: impl FnMut(&BatchFile, &Result<Report, Error>) -> bool,
) -> Result<BatchSummary, Error> {
    let stmts = on_eval_thread(|| parse_script(script, l)).unwrap_or_else(|p| std::panic::resume_unwind(p))?;
    let mut sum = BatchSummary::default();
    for f in files {
        let res = on_eval_thread(|| run(&stmts, f)).unwrap_or_else(|p| Err(panic_error(p.as_ref())));
        match &res {
            Ok(_) => sum.ok += 1,
            Err(e) => sum.failed.push((f.input.clone(), e.kind)),
        }
        if !on_file(f, &res) {
            break;
        }
    }
    Ok(sum)
}

fn panic_error(p: &(dyn std::any::Any + Send)) -> Error {
    let msg = match (p.downcast_ref::<&str>(), p.downcast_ref::<String>()) {
        (Some(s), _) => s.to_string(),
        (_, Some(s)) => s.clone(),
        _ => "no message".into(),
    };
    Error::new(ErrorKind::Io, None, format!("internal error (panic): {}; this is a bug", clip(&msg, 200)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Vec<BatchFile> {
        ["a.png", "b.png", "c.png"].iter().map(|n| BatchFile { input: n.to_string(), output: None }).collect()
    }

    #[test]
    fn m1b_batch_panic_isolated() {
        let ok = || Ok(Report { lines: Vec::new(), written: Vec::new() });
        let mut seen = Vec::new();
        let run = |_: &[Stmt], f: &BatchFile| if f.input == "b.png" { panic!("boom in {}", f.input) } else { ok() };
        let sum = run_each("x = 1", &Limits::default(), &files(), run, |f, res| {
            seen.push((f.input.clone(), res.clone()));
            true
        })
        .unwrap();
        assert_eq!(seen.len(), 3, "the files after the panic still run");
        let e = seen[1].1.as_ref().unwrap_err();
        assert_eq!(e.to_string(), "error: internal error (panic): boom in b.png; this is a bug");
        assert_eq!((e.kind, e.disk_state()), (ErrorKind::Io, "(nothing written)".to_string()));
        assert!(seen[0].1.is_ok() && seen[2].1.is_ok());
        assert_eq!((sum.line(), sum.exit_code()), ("batch 2 ok, 1 failed: b.png".to_string(), 1));
        // `on_file` returning false stops the batch after that file.
        let mut n = 0;
        let sum = run_each(
            "x = 1",
            &Limits::default(),
            &files(),
            |_, _| ok(),
            |_, _| {
                n += 1;
                false
            },
        )
        .unwrap();
        assert_eq!((n, sum.ok), (1, 1));
        // A syntax error is reported once, before any file runs.
        let e = run_each("x = (", &Limits::default(), &files(), |_, _| unreachable!(), |_, _| true).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Script);
    }
}
