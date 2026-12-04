//! Pigment: headless, checkable image editing for AI agents.
//!
//! ```text
//! page = load("page.png")
//! face = lines(page) & bbox(28, 30, 40, 40) | name("face")
//! page | recolor(face, to=#7a3b2e) | check(unchanged_outside(face)) | save("out/p.png")
//! ```
//!
//! [`eval`] runs a script as one transaction: files are written only after every
//! statement and check succeeded, and the result is a short text report. A [`Session`]
//! keeps named masks between evals.
#![forbid(unsafe_code)]

mod batch;
mod eval;
mod lex;
mod ops;
mod parse;

pub use batch::{BatchSummary, plan_batch, run_batch};
pub use eval::{BatchFile, Report, Session, eval};
pub use pigment_core::{Image, Limits};
pub use pigment_io::Sandbox;

/// A line/column position in a script, both 1-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub line: u32,
    pub col: u32,
}

/// What kind of failure an [`Error`] is; decides the CLI exit code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Syntax, unknown op, bad argument, or an op that cannot run. Exit code 1.
    Script,
    /// File access, sandbox, limits or codec failure. Exit code 1.
    Io,
    /// A `check(...)` found a broken contract. Exit code 3.
    Check,
}

/// A failed eval. Display gives the agent-facing text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub span: Option<Span>,
    pub msg: String,
    /// Files already written when the failure happened. Empty unless renaming finished
    /// outputs into place failed partway (disk full, permissions).
    pub written: Vec<String>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, span: Option<Span>, msg: String) -> Error {
        Error { kind, span, msg, written: Vec::new() }
    }

    pub(crate) fn script(span: Span, msg: String) -> Error {
        Error::new(ErrorKind::Script, Some(span), msg)
    }

    pub(crate) fn io(span: Span, msg: String) -> Error {
        Error::new(ErrorKind::Io, Some(span), msg)
    }

    /// The CLI exit code for this error.
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            ErrorKind::Script | ErrorKind::Io => 1,
            ErrorKind::Check => 3,
        }
    }

    /// The closing line of an error report: what is on disk now.
    pub fn disk_state(&self) -> String {
        if self.written.is_empty() {
            "(nothing written)".into()
        } else {
            format!("(partial write: {})", self.written.join(" "))
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.span {
            Some(s) => write!(f, "error l{} c{}: {}", s.line, s.col, self.msg),
            None => write!(f, "error: {}", self.msg),
        }
    }
}

impl std::error::Error for Error {}

/// Levenshtein distance, for "did you mean" hints.
pub(crate) fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, &cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// "did you mean X? " for the closest candidate within distance 2, else "".
pub(crate) fn did_you_mean<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    candidates
        .into_iter()
        .map(|c| (edit_distance(word, c), c))
        .filter(|&(d, _)| d <= 2)
        .min()
        .map(|(_, c)| format!("did you mean {c}? "))
        .unwrap_or_default()
}

/// Turns raw script bytes into text: checks `max_script_bytes`, then UTF-8.
/// Errors exit with code 1 like any other script error.
pub fn script_from_bytes(bytes: Vec<u8>, limits: &Limits) -> Result<String, Error> {
    if bytes.len() > limits.max_script_bytes {
        return Err(script_too_long(limits));
    }
    String::from_utf8(bytes).map_err(|e| {
        let at = e.utf8_error().valid_up_to();
        Error::new(ErrorKind::Script, None, format!("script is not UTF-8 (bad byte at offset {at})"))
    })
}

/// The error for a script over `max_script_bytes`.
pub fn script_too_long(limits: &Limits) -> Error {
    Error::new(
        ErrorKind::Script,
        None,
        format!("script is more than {} bytes (limit max_script_bytes)", limits.max_script_bytes),
    )
}

/// `s` cut to at most `max` characters, with "..." when cut, so no single token can blow up
/// a report or error message.
pub(crate) fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 3).collect::<String>() + "..." }
}
