//! Evaluator: runs statements, collects deferred writes, commits them, builds the report.

use crate::lex::lex;
use crate::ops::{CHECK_OPS, OPS, Op, ParamDefault};
use crate::parse::{Arg, BinOp, Call, Expr, Stmt, parse};
use crate::{Error, ErrorKind, Span, clip, did_you_mean};
use pigment_core::{Image, Limits, Mask, Rect};
use pigment_io::Sandbox;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// The eval's memory budget: bytes of every live image, mask and encoded output.
pub(crate) struct Budget {
    used: Cell<u64>,
    max: u64,
}

/// A value whose bytes count toward the budget for as long as it lives, wherever it is held:
/// a variable, a half-evaluated expression, a check, a pending save.
pub(crate) struct Held<T> {
    pub v: T,
    bytes: u64,
    budget: Rc<Budget>,
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        self.budget.used.set(self.budget.used.get() - self.bytes);
    }
}

pub(crate) type ImageV = Rc<Held<Image>>;
pub(crate) type MaskV = Rc<Held<Arc<Mask>>>;

/// A mask without a size yet (`bbox(...)`, `all()`, or one of those inverted). It takes the
/// size of the image or mask it meets. Plain data, so it is cheap to keep and to drop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    /// `None` is the whole image.
    pub rect: Option<Rect>,
    pub inverted: bool,
}

impl Shape {
    pub(crate) fn resolve(&self, w: u32, h: u32) -> Result<Mask, String> {
        let m = match self.rect {
            None => Mask::full(w, h),
            Some(r) => Mask::from_rect(w, h, r)?,
        };
        Ok(if self.inverted { m.not() } else { m })
    }
}

/// A runtime value. Images and masks are shared, so naming or passing one never copies pixels.
#[derive(Clone)]
pub(crate) enum Value {
    Image(ImageV),
    Mask(MaskV),
    Shape(Shape),
    Int(i64),
    Str(String),
    Color([u8; 4]),
    Palette(Rc<Vec<[u8; 4]>>),
    Check(Rc<crate::ops::CheckSpec>),
}

impl Value {
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Value::Image(_) => "image",
            Value::Mask(_) | Value::Shape(_) => "mask",
            Value::Int(_) => "int",
            Value::Str(_) => "string",
            Value::Color(_) => "colour",
            Value::Palette(_) => "palette",
            Value::Check(_) => "check",
        }
    }
}

/// A named mask kept between evals.
#[derive(Clone)]
pub(crate) enum Named {
    Mask(Arc<Mask>),
    Shape(Shape),
}

impl Named {
    fn same(&self, other: &Named) -> bool {
        match (self, other) {
            (Named::Mask(a), Named::Mask(b)) => Arc::ptr_eq(a, b),
            (Named::Shape(a), Named::Shape(b)) => a == b,
            _ => false,
        }
    }
}

/// State kept between evals: masks named with `name()`. An eval that fails leaves it unchanged.
#[derive(Clone, Default)]
pub struct Session {
    masks: BTreeMap<String, Named>,
}

impl PartialEq for Session {
    fn eq(&self, other: &Session) -> bool {
        self.masks.len() == other.masks.len()
            && self.masks.iter().zip(&other.masks).all(|((ka, a), (kb, b))| ka == kb && a.same(b))
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Session {:?}", self.mask_names())
    }
}

impl Session {
    pub(crate) fn has_mask(&self, name: &str) -> bool {
        self.masks.contains_key(name)
    }

    /// Names of the masks kept in this session, sorted.
    pub fn mask_names(&self) -> Vec<&str> {
        self.masks.keys().map(String::as_str).collect()
    }

    /// Runs `script` as one transaction inside `sandbox`; see [`eval`].
    ///
    /// Masks named with `name()` are kept for later evals, but only if the whole eval
    /// succeeded: a failed eval leaves the session exactly as it was.
    pub fn eval(&mut self, script: &str, sandbox: &Sandbox, limits: &Limits) -> Result<Report, Error> {
        self.eval_as(script, sandbox, limits, None)
    }

    /// Runs `script` as one file of a batch: like [`Session::eval`], with `input()` and
    /// `output()` giving the file's paths, and `save` allowed only to `output()`.
    pub fn eval_file(
        &mut self,
        script: &str,
        sandbox: &Sandbox,
        limits: &Limits,
        file: &BatchFile,
    ) -> Result<Report, Error> {
        self.eval_as(script, sandbox, limits, Some(file))
    }

    fn eval_as(
        &mut self,
        script: &str,
        sandbox: &Sandbox,
        limits: &Limits,
        batch: Option<&BatchFile>,
    ) -> Result<Report, Error> {
        let session = &*self;
        let run = || run_stmts(&parse_script(script, limits)?, sandbox, limits, session, batch);
        let (report, named) = on_eval_thread(run).unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        self.masks.extend(named);
        Ok(report)
    }
}

/// One file of a batch: the paths `input()` and `output()` return, normalized (`/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchFile {
    pub input: String,
    /// `None` when the batch has no `--out`.
    pub output: Option<String>,
}

/// The result of a successful eval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// One line per op effect, in run order.
    pub lines: Vec<String>,
    /// Paths written (script spelling, `/` separators), in order.
    pub written: Vec<String>,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "ok")?;
        for l in &self.lines {
            writeln!(f, " {l}")?;
        }
        Ok(())
    }
}

/// A save waiting for the end of the eval.
pub(crate) struct Pending {
    pub path: String,
    /// Where the file will land, lower-cased for comparison (so `A.png` and `a.png` clash on
    /// every OS, as they would on Windows).
    pub key: PathBuf,
    pub span: Span,
    pub bytes: Held<Vec<u8>>,
    pub w: u32,
    pub h: u32,
    /// Appended to the report's `wrote` line, e.g. that a JPEG is lossy.
    pub note: Option<String>,
}

pub(crate) struct Ctx<'a> {
    pub sandbox: &'a Sandbox,
    pub limits: &'a Limits,
    pub session: &'a Session,
    /// The file being run, when this eval is one file of a batch.
    pub batch: Option<&'a BatchFile>,
    budget: Rc<Budget>,
    pub vars: BTreeMap<String, Value>,
    /// Masks named in this eval (held, so they count toward the budget); they join the
    /// session if the eval succeeds.
    pub named: BTreeMap<String, Value>,
    pub lines: Vec<String>,
    pub pending: Vec<Pending>,
    ops_run: usize,
}

/// One bound argument.
#[derive(Clone)]
pub(crate) struct Slot {
    pub value: Value,
    pub span: Span,
    /// Source-like text of the argument, for reports.
    pub label: String,
}

/// Bound arguments of one call: one slot per parameter, plus the extra positional arguments
/// of a variadic op.
pub(crate) struct Args {
    pub span: Span,
    pub op: &'static str,
    /// The call as written, with a piped-in value shown as its first argument.
    pub label: String,
    pub slots: Vec<Option<Slot>>,
    pub rest: Vec<Slot>,
    /// For a pipe stage: the pipe's head value, the baseline of checks.
    pub base: Option<Value>,
}

/// Runs `script` as one transaction inside `sandbox`, with a fresh session.
///
/// Files are written only after every statement and check succeeded: all outputs are first
/// written to temp files, then renamed into place. If anything fails before the first rename,
/// nothing is written. If a rename itself fails (disk or permission trouble), the error lists
/// the files already written in [`Error::written`].
pub fn eval(script: &str, sandbox: &Sandbox, limits: &Limits) -> Result<Report, Error> {
    Session::default().eval(script, sandbox, limits)
}

/// Stack for the eval thread: room for `max_depth` = 256 levels with margin, even in debug builds.
const EVAL_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Runs `f` on a thread with a fixed, generous stack. Lexing, parsing and evaluation recurse
/// once per nesting level (bounded by `max_depth`), so the depth limit then holds whatever
/// stack the caller has (Windows main threads get only 1 MiB). A panic comes back as `Err`.
pub(crate) fn on_eval_thread<R: Send>(
    f: impl FnOnce() -> Result<R, Error> + Send,
) -> std::thread::Result<Result<R, Error>> {
    std::thread::scope(|s| {
        match std::thread::Builder::new().name("pigment-eval".into()).stack_size(EVAL_STACK_BYTES).spawn_scoped(s, f) {
            Ok(h) => h.join(),
            Err(e) => Ok(Err(Error::new(
                ErrorKind::Io,
                None,
                format!("cannot start eval thread: {}", pigment_io::io_msg(&e)),
            ))),
        }
    })
}

/// Checks the script size, drops a leading BOM, lexes and parses. Run it on the eval thread.
pub(crate) fn parse_script(script: &str, limits: &Limits) -> Result<Vec<Stmt>, Error> {
    if script.len() > limits.max_script_bytes {
        return Err(crate::script_too_long(limits));
    }
    let script = script.strip_prefix('\u{feff}').unwrap_or(script);
    parse(&lex(script)?, limits.max_depth)
}

/// Runs parsed statements as one transaction; `batch` is the file when this eval is one file
/// of a batch. Run it on the eval thread.
pub(crate) fn run_stmts(
    stmts: &[Stmt],
    sandbox: &Sandbox,
    limits: &Limits,
    session: &Session,
    batch: Option<&BatchFile>,
) -> Result<(Report, BTreeMap<String, Named>), Error> {
    let mut ctx = Ctx {
        sandbox,
        limits,
        session,
        batch,
        budget: Rc::new(Budget { used: Cell::new(0), max: limits.max_eval_bytes }),
        vars: BTreeMap::new(),
        named: BTreeMap::new(),
        lines: Vec::new(),
        pending: Vec::new(),
        ops_run: 0,
    };
    for (k, v) in &session.masks {
        let v = match v {
            Named::Mask(m) => Value::Mask(ctx.hold_mask(m.clone())),
            Named::Shape(s) => Value::Shape(*s),
        };
        ctx.vars.insert(k.clone(), v);
    }
    for st in stmts {
        match st {
            Stmt::Assign { name, span, expr } => {
                if is_op(name) {
                    return Err(Error::script(*span, format!("'{name}' is an op name; pick another variable name")));
                }
                let v = ctx.eval(expr)?;
                ctx.vars.insert(name.clone(), v);
            }
            Stmt::Expr(e) => {
                ctx.eval(e)?;
            }
        }
    }
    let named = std::mem::take(&mut ctx.named)
        .into_iter()
        .filter_map(|(k, v)| match v {
            Value::Mask(m) => Some((k, Named::Mask(m.v.clone()))),
            Value::Shape(s) => Some((k, Named::Shape(s))),
            _ => None,
        })
        .collect();
    Ok((commit(ctx)?, named))
}

pub(crate) fn is_op(name: &str) -> bool {
    OPS.iter().any(|o| o.name == name)
}

/// Phase 1 stages every output as a temp file; phase 2 renames them into place. Staged files
/// left over by a failure are dropped newest first, so each removes the directories it made.
fn commit(mut ctx: Ctx) -> Result<Report, Error> {
    // Newest at the front: a VecDeque drops front to back.
    let mut staged = std::collections::VecDeque::new();
    for p in &ctx.pending {
        let s = ctx.sandbox.stage_write(&p.path, &p.bytes.v).map_err(|e| Error::new(ErrorKind::Io, Some(p.span), e))?;
        staged.push_front(s);
    }
    let mut written = Vec::new();
    for p in &ctx.pending {
        let s = staged.pop_back().expect("one staged write per pending save");
        if let Err(e) = s.commit() {
            let mut err = Error::new(ErrorKind::Io, Some(p.span), e);
            err.written = written;
            return Err(err);
        }
        written.push(p.path.clone());
        let note = p.note.as_ref().map(|n| format!(" {n}")).unwrap_or_default();
        ctx.lines.push(format!("wrote {} {}x{}{note}", p.path, p.w, p.h));
    }
    Ok(Report { lines: ctx.lines, written })
}

impl Ctx<'_> {
    fn hold<T>(&self, v: T, bytes: u64) -> Held<T> {
        self.budget.used.set(self.budget.used.get() + bytes);
        Held { v, bytes, budget: self.budget.clone() }
    }

    pub(crate) fn hold_image(&self, img: Image) -> ImageV {
        let bytes = img.as_rgba8().len() as u64;
        Rc::new(self.hold(img, bytes))
    }

    pub(crate) fn hold_mask(&self, m: Arc<Mask>) -> MaskV {
        let bytes = mask_bytes(&m);
        Rc::new(self.hold(m, bytes))
    }

    /// Counts the allocation, not just the length (the encoders return exact-size buffers).
    pub(crate) fn hold_bytes(&self, b: Vec<u8>) -> Held<Vec<u8>> {
        let n = b.capacity() as u64;
        self.hold(b, n)
    }

    /// Refuses to allocate `new_bytes` (output plus work space) if the eval would then hold
    /// more than `max_eval_bytes`, counting every image, mask and pending output still alive.
    pub(crate) fn reserve(&self, new_bytes: u64, span: Span, what: &str) -> Result<(), Error> {
        self.reserve_hint(new_bytes, span, what, "split the work into several evals")
    }

    /// [`Self::reserve`] with the last sentence of the error, the one that teaches the fix.
    pub(crate) fn reserve_hint(&self, new_bytes: u64, span: Span, what: &str, hint: &str) -> Result<(), Error> {
        let live = self.budget.used.get().saturating_add(new_bytes);
        if live > self.budget.max {
            return Err(Error::script(
                span,
                format!(
                    "{what}: this eval would hold {live} bytes of images, masks and work space; max is {} \
                     (limit max_eval_bytes). {hint}",
                    self.budget.max
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn eval(&mut self, e: &Expr) -> Result<Value, Error> {
        Ok(match e {
            Expr::Int(n, _) => Value::Int(*n),
            Expr::Str(s, _) => Value::Str(s.clone()),
            Expr::Color(c, _) => Value::Color(*c),
            Expr::Var(name, span) => match self.vars.get(name) {
                Some(v) => v.clone(),
                None => return Err(self.unknown_name(name, *span)),
            },
            Expr::Call(c) => self.call(c, None, None)?,
            Expr::Pipe { head, stages } => {
                let base = self.eval(head)?;
                let (mut v, mut span, mut label) = (base.clone(), head.span(), head.label());
                for st in stages {
                    v = self.call(st, Some(Slot { value: v, span, label: label.clone() }), Some(base.clone()))?;
                    label = clip(&format!("{label} | {}", st.label(None)), 48);
                    span = st.span;
                }
                v
            }
            Expr::Bin { op, span, lhs, rhs } => {
                let (l, r) = (self.eval(lhs)?, self.eval(rhs)?);
                self.count_op(*span)?;
                self.binary(*op, *span, l, r)?
            }
            Expr::Not { span, inner } => {
                let v = self.eval(inner)?;
                self.count_op(*span)?;
                match v {
                    Value::Mask(m) => {
                        self.reserve(mask_bytes(&m.v), *span, "'~'")?;
                        Value::Mask(self.hold_mask(Arc::new(m.v.not())))
                    }
                    Value::Shape(s) => Value::Shape(Shape { inverted: !s.inverted, ..s }),
                    v => return Err(Error::script(*span, format!("'~' needs a mask, got {}", v.type_name()))),
                }
            }
        })
    }

    fn unknown_name(&self, name: &str, span: Span) -> Error {
        if let Some(op) = OPS.iter().find(|o| o.name == name) {
            return Error::script(span, format!("'{name}' is an op; call it: {}", op.usage()));
        }
        let hint = did_you_mean(name, self.vars.keys().map(String::as_str));
        let mut known: Vec<String> = self.vars.keys().take(20).map(|k| clip(k, 24)).collect();
        if self.vars.len() > 20 {
            known.push(format!("and {} more", self.vars.len() - 20));
        }
        let known = if known.is_empty() { "none yet".to_string() } else { known.join(" ") };
        Error::script(span, format!("unknown name '{}'. {hint}defined: {known}", clip(name, 40)))
    }

    pub(crate) fn count_op(&mut self, span: Span) -> Result<(), Error> {
        self.ops_run += 1;
        if self.ops_run > self.limits.max_ops {
            return Err(Error::script(
                span,
                format!("more than {} ops and operators (limit max_ops)", self.limits.max_ops),
            ));
        }
        Ok(())
    }

    fn binary(&mut self, op: BinOp, span: Span, l: Value, r: Value) -> Result<Value, Error> {
        let sym = op.symbol();
        let what = format!("'{sym}'");
        let size_err = |r: String| Error::script(span, format!("'{sym}': {r}"));
        let (a, b) = match (l, r) {
            (Value::Mask(a), Value::Mask(b)) => (a, b),
            (Value::Mask(a), Value::Shape(s)) => {
                self.reserve(mask_bytes(&a.v), span, &what)?;
                let b = s.resolve(a.v.width(), a.v.height()).map_err(size_err)?;
                (a, self.hold_mask(Arc::new(b)))
            }
            (Value::Shape(s), Value::Mask(b)) => {
                self.reserve(mask_bytes(&b.v), span, &what)?;
                let a = s.resolve(b.v.width(), b.v.height()).map_err(size_err)?;
                (self.hold_mask(Arc::new(a)), b)
            }
            (Value::Shape(_), Value::Shape(_)) => {
                return Err(Error::script(
                    span,
                    format!(
                        "'{sym}' between two masks without a size (bbox/all); give one a size first, \
                         e.g. bbox(...) & all(img)"
                    ),
                ));
            }
            (l, r) => {
                return Err(Error::script(
                    span,
                    format!("'{sym}' needs masks, got {} and {}", l.type_name(), r.type_name()),
                ));
            }
        };
        let (am, bm) = (&a.v, &b.v);
        if (am.width(), am.height()) != (bm.width(), bm.height()) {
            return Err(Error::script(
                span,
                format!(
                    "'{sym}' needs masks of the same size, got {}x{} and {}x{}",
                    am.width(),
                    am.height(),
                    bm.width(),
                    bm.height()
                ),
            ));
        }
        self.reserve(mask_bytes(am), span, &what)?;
        let out = match op {
            BinOp::And => am.and(bm),
            BinOp::Or => am.or(bm),
            BinOp::Minus => am.minus(bm),
        };
        Ok(Value::Mask(self.hold_mask(Arc::new(out))))
    }

    fn call(&mut self, c: &Call, input: Option<Slot>, base: Option<Value>) -> Result<Value, Error> {
        let op = OPS.iter().find(|o| o.name == c.name).ok_or_else(|| {
            let names: Vec<&str> = OPS.iter().map(|o| o.name).collect();
            let hint = did_you_mean(&c.name, names.iter().copied());
            let help =
                if hint.is_empty() { format!("valid: {}", names.join(" ")) } else { hint.trim_end().to_string() };
            Error::script(c.span, format!("unknown op '{}'. {help}", clip(&c.name, 40)))
        })?;
        self.count_op(c.span)?;
        // A check never takes the image it checks: `img | diff_vs(r)` would bind img as `ref`
        // and build a check that nothing runs. (A mask may be piped into a check's mask.)
        if let Some(Slot { value: Value::Image(_), .. }) = &input
            && CHECK_OPS.contains(&op.name)
        {
            return Err(Error::script(
                c.span,
                format!("{} is a check; use it inside check(): img | ... | check({})", op.name, op.example()),
            ));
        }
        let label = c.label(input.as_ref().map(|s| s.label.as_str()));
        let mut args = self.bind(op, c.span, input, &c.args)?;
        args.label = label;
        args.base = base;
        (op.run)(self, &args)
    }

    /// Matches the piped-in value, positional and named arguments to the op's parameters.
    fn bind(&mut self, op: &Op, span: Span, input: Option<Slot>, args: &[Arg]) -> Result<Args, Error> {
        let names: Vec<&str> = op.params.iter().map(|p| p.0).collect();
        let sig = op.usage();
        let mut slots: Vec<Option<Slot>> = vec![None; op.params.len()];
        let mut rest = Vec::new();
        let rest_at = op.params.iter().position(|p| p.1 == ParamDefault::Rest);
        let mut pos = 0;
        if let Some(p) = input {
            if op.params.is_empty() {
                return Err(Error::script(span, format!("{} takes no input; it cannot follow '|'", op.name)));
            }
            if rest_at == Some(0) {
                rest.push(p);
            } else {
                slots[0] = Some(p);
                pos = 1;
            }
        }
        for a in args {
            let at = a.value.span();
            let idx = match &a.name {
                None if Some(pos) == rest_at => None,
                None if pos < op.params.len() => {
                    pos += 1;
                    Some(pos - 1)
                }
                None => return Err(Error::script(at, format!("too many arguments; usage: {sig}"))),
                Some((n, s)) => match names.iter().position(|p| p == n) {
                    Some(i) if Some(i) == rest_at => {
                        return Err(Error::script(
                            *s,
                            format!("{}: '{n}' are given by position, not by name; usage: {sig}", op.name),
                        ));
                    }
                    Some(i) => Some(i),
                    None => {
                        return Err(Error::script(
                            *s,
                            format!(
                                "{}: unknown argument '{}'. {}usage: {sig}",
                                op.name,
                                clip(n, 40),
                                did_you_mean(n, names.iter().copied())
                            ),
                        ));
                    }
                },
            };
            let value = self.eval(&a.value)?;
            let slot = Slot { value, span: at, label: a.value.label() };
            match idx {
                None => rest.push(slot),
                Some(i) if slots[i].is_some() => {
                    return Err(Error::script(at, format!("{}: '{}' given twice", op.name, names[i])));
                }
                Some(i) => slots[i] = Some(slot),
            }
        }
        for (i, (name, def)) in op.params.iter().map(|p| (p.0, p.1)).enumerate() {
            if slots[i].is_none() {
                match def {
                    ParamDefault::Req => {
                        return Err(Error::script(
                            span,
                            format!("{}: missing argument '{name}'; usage: {sig}", op.name),
                        ));
                    }
                    ParamDefault::Int(n) => slots[i] = Some(Slot { value: Value::Int(n), span, label: n.to_string() }),
                    ParamDefault::Opt | ParamDefault::Rest => {}
                }
            }
        }
        Ok(Args { span, op: op.name, label: String::new(), slots, rest, base: None })
    }

    pub(crate) fn target_key(&self, path: &str) -> Result<PathBuf, String> {
        target_key(self.sandbox, path)
    }
}

/// The comparison key of a would-be write target: canonical location (an existing file by its
/// long name), case folded per character.
pub(crate) fn target_key(sandbox: &Sandbox, path: &str) -> Result<PathBuf, String> {
    Ok(fold_key(&sandbox.check_write(path)?))
}

/// `p` case folded per character, as NTFS compares names.
pub(crate) fn fold_key(p: &Path) -> PathBuf {
    PathBuf::from(pigment_io::fold_case(&p.to_string_lossy()))
}

pub(crate) fn mask_bytes(m: &Mask) -> u64 {
    u64::from(m.width()) * u64::from(m.height())
}
