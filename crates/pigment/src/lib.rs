//! Pigment: headless, checkable image editing for AI agents.
//!
//! ```text
//! page = load("page.png")
//! page | crop(10, 10, 64, 64) | save("out/face.png")
//! ```
//!
//! [`eval`] runs a script as one transaction: files are written only after every
//! statement succeeded, and the result is a short text report.
#![forbid(unsafe_code)]

mod eval;
mod lex;
mod parse;

pub use eval::{Report, eval};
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
}

/// A failed eval. Display gives the agent-facing text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub span: Option<Span>,
    pub msg: String,
}

impl Error {
    pub(crate) fn script(span: Span, msg: String) -> Error {
        Error { kind: ErrorKind::Script, span: Some(span), msg }
    }

    pub(crate) fn io(span: Span, msg: String) -> Error {
        Error { kind: ErrorKind::Io, span: Some(span), msg }
    }

    /// The CLI exit code for this error.
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            ErrorKind::Script | ErrorKind::Io => 1,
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
