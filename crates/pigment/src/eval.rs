//! Evaluator: runs statements, collects deferred writes, commits them, builds the report.

use crate::lex::lex;
use crate::ops::{OPS, Op, ParamDefault};
use crate::parse::{Arg, BinOp, Call, Expr, Stmt, parse};
use crate::{Error, ErrorKind, Span, did_you_mean};
use pigment_core::{Image, Limits, Mask};
use pigment_io::Sandbox;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// A mask that takes its size from the image it meets (`bbox(...)`, `all()`, and algebra on
/// them). Fails if it does not fit that size.
pub(crate) type Shape = Arc<dyn Fn(u32, u32) -> Result<Mask, Error> + Send + Sync>;

/// A runtime value. Images and masks are shared, so naming or passing one never copies pixels.
#[derive(Clone)]
pub(crate) enum Value {
    Image(Rc<Image>),
    Mask(Arc<Mask>),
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
    fn value(&self) -> Value {
        match self {
            Named::Mask(m) => Value::Mask(m.clone()),
            Named::Shape(s) => Value::Shape(s.clone()),
        }
    }

    fn same(&self, other: &Named) -> bool {
        match (self, other) {
            (Named::Mask(a), Named::Mask(b)) => Arc::ptr_eq(a, b),
            (Named::Shape(a), Named::Shape(b)) => Arc::ptr_eq(a, b),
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
        let session = &*self;
        // Evaluation recurses once per nesting level (bounded by `max_depth`). Run it on a
        // thread with a fixed, generous stack so the depth limit holds whatever stack the
        // caller has (Windows main threads get only 1 MiB).
        let (report, named) = std::thread::scope(|s| {
            std::thread::Builder::new()
                .name("pigment-eval".into())
                .stack_size(EVAL_STACK_BYTES)
                .spawn_scoped(s, || eval_here(script, sandbox, limits, session))
                .map_err(|e| {
                    Error::new(ErrorKind::Io, None, format!("cannot start eval thread: {}", pigment_io::io_msg(&e)))
                })?
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })?;
        self.masks.extend(named);
        Ok(report)
    }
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
    pub line: u32,
    pub bytes: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

pub(crate) struct Ctx<'a> {
    pub sandbox: &'a Sandbox,
    pub limits: &'a Limits,
    pub session: &'a Session,
    pub vars: BTreeMap<String, Value>,
    /// Masks named in this eval; they join the session if the eval succeeds.
    pub named: BTreeMap<String, Named>,
    /// The head value of each pipe being evaluated, innermost last: the baseline for checks.
    pub bases: Vec<Value>,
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
    /// The call as written (without a piped-in first argument).
    pub label: String,
    pub slots: Vec<Option<Slot>>,
    pub rest: Vec<Slot>,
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

fn eval_here(
    script: &str,
    sandbox: &Sandbox,
    limits: &Limits,
    session: &Session,
) -> Result<(Report, BTreeMap<String, Named>), Error> {
    if script.len() > limits.max_script_bytes {
        return Err(crate::script_too_long(limits));
    }
    let script = script.strip_prefix('\u{feff}').unwrap_or(script);
    let stmts = parse(&lex(script)?, limits.max_depth)?;
    let vars = session.masks.iter().map(|(k, v)| (k.clone(), v.value())).collect();
    let mut ctx = Ctx {
        sandbox,
        limits,
        session,
        vars,
        named: BTreeMap::new(),
        bases: Vec::new(),
        lines: Vec::new(),
        pending: Vec::new(),
        ops_run: 0,
    };
    for st in &stmts {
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
    let named = std::mem::take(&mut ctx.named);
    Ok((commit(ctx)?, named))
}

pub(crate) fn is_op(name: &str) -> bool {
    OPS.iter().any(|o| o.name == name)
}

/// Phase 1 stages every output as a temp file; phase 2 renames them into place.
fn commit(mut ctx: Ctx) -> Result<Report, Error> {
    let mut staged = Vec::new();
    for p in &ctx.pending {
        let s = ctx
            .sandbox
            .stage_write(&p.path, &p.bytes)
            .map_err(|e| Error::new(ErrorKind::Io, Some(Span { line: p.line, col: 1 }), e))?;
        staged.push(s);
    }
    let mut written = Vec::new();
    for (s, p) in staged.into_iter().zip(&ctx.pending) {
        if let Err(e) = s.commit() {
            let mut err = Error::new(ErrorKind::Io, Some(Span { line: p.line, col: 1 }), e);
            err.written = written;
            return Err(err);
        }
        written.push(p.path.clone());
        ctx.lines.push(format!("wrote {} {}x{}", p.path, p.w, p.h));
    }
    Ok(Report { lines: ctx.lines, written })
}

impl Ctx<'_> {
    pub(crate) fn eval(&mut self, e: &Expr) -> Result<Value, Error> {
        Ok(match e {
            Expr::Int(n, _) => Value::Int(*n),
            Expr::Str(s, _) => Value::Str(s.clone()),
            Expr::Color(c, _) => Value::Color(*c),
            Expr::Var(name, span) => self.vars.get(name).cloned().ok_or_else(|| {
                let hint = did_you_mean(name, self.vars.keys().map(String::as_str));
                let known = if self.vars.is_empty() {
                    "none yet".to_string()
                } else {
                    self.vars.keys().cloned().collect::<Vec<_>>().join(" ")
                };
                Error::script(*span, format!("unknown name '{name}'. {hint}defined: {known}"))
            })?,
            Expr::Call(c) => self.call(c, None)?,
            Expr::Pipe { head, stages } => {
                let mut v = self.eval(head)?;
                self.bases.push(v.clone());
                let mut r = Ok(());
                for st in stages {
                    match self.call(st, Some(Slot { value: v.clone(), span: head.span(), label: head.label() })) {
                        Ok(next) => v = next,
                        Err(e) => {
                            r = Err(e);
                            break;
                        }
                    }
                }
                self.bases.pop();
                r?;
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
                        self.reserve(mask_bytes(&m), *span, "'~'", &[])?;
                        Value::Mask(Arc::new(m.not()))
                    }
                    Value::Shape(s) => Value::Shape(Arc::new(move |w, h| Ok(s(w, h)?.not()))),
                    v => return Err(Error::script(*span, format!("'~' needs a mask, got {}", v.type_name()))),
                }
            }
        })
    }

    fn count_op(&mut self, span: Span) -> Result<(), Error> {
        self.ops_run += 1;
        if self.ops_run > self.limits.max_ops {
            return Err(Error::script(span, format!("more than {} op calls (limit max_ops)", self.limits.max_ops)));
        }
        Ok(())
    }

    fn binary(&mut self, op: BinOp, span: Span, l: Value, r: Value) -> Result<Value, Error> {
        let f = move |a: &Mask, b: &Mask| match op {
            BinOp::And => a.and(b),
            BinOp::Or => a.or(b),
            BinOp::Minus => a.minus(b),
        };
        let sym = op.symbol();
        let (a, b) = match (l, r) {
            (Value::Shape(a), Value::Shape(b)) => {
                return Ok(Value::Shape(Arc::new(move |w, h| Ok(f(&a(w, h)?, &b(w, h)?)))));
            }
            (Value::Mask(a), Value::Shape(s)) => {
                self.reserve(mask_bytes(&a), span, &format!("'{sym}'"), &[])?;
                let b = Arc::new(s(a.width(), a.height())?);
                (a, b)
            }
            (Value::Shape(s), Value::Mask(b)) => {
                self.reserve(mask_bytes(&b), span, &format!("'{sym}'"), &[])?;
                (Arc::new(s(b.width(), b.height())?), b)
            }
            (Value::Mask(a), Value::Mask(b)) => (a, b),
            (l, r) => {
                return Err(Error::script(
                    span,
                    format!("'{sym}' needs masks, got {} and {}", l.type_name(), r.type_name()),
                ));
            }
        };
        if (a.width(), a.height()) != (b.width(), b.height()) {
            return Err(Error::script(
                span,
                format!(
                    "'{sym}' needs masks of the same size, got {}x{} and {}x{}",
                    a.width(),
                    a.height(),
                    b.width(),
                    b.height()
                ),
            ));
        }
        self.reserve(mask_bytes(&a), span, &format!("'{sym}'"), &[Value::Mask(b.clone())])?;
        Ok(Value::Mask(Arc::new(f(&a, &b))))
    }

    fn call(&mut self, c: &Call, prefix: Option<Slot>) -> Result<Value, Error> {
        let op = OPS.iter().find(|o| o.name == c.name).ok_or_else(|| {
            let names: Vec<&str> = OPS.iter().map(|o| o.name).collect();
            let hint = did_you_mean(&c.name, names.iter().copied());
            let help =
                if hint.is_empty() { format!("valid: {}", names.join(" ")) } else { hint.trim_end().to_string() };
            Error::script(c.span, format!("unknown op '{}'. {help}", c.name))
        })?;
        self.count_op(c.span)?;
        let mut args = self.bind(op, c.span, prefix, &c.args)?;
        args.label = c.label();
        (op.run)(self, &args)
    }

    /// Matches the pipe value, positional and named arguments to the op's parameters.
    fn bind(&mut self, op: &Op, span: Span, prefix: Option<Slot>, args: &[Arg]) -> Result<Args, Error> {
        let names: Vec<&str> = op.params.iter().map(|p| p.0).collect();
        let sig = format!("{}({})", op.name, op.params.iter().map(|p| p.sig()).collect::<Vec<_>>().join(", "));
        let mut slots: Vec<Option<Slot>> = vec![None; op.params.len()];
        let mut rest = Vec::new();
        let rest_at = op.params.iter().position(|p| p.1 == ParamDefault::Rest);
        let mut pos = 0;
        if let Some(p) = prefix {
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
                None if Some(pos) == rest_at || rest_at.is_some_and(|r| pos > r) => None,
                None if pos < op.params.len() => {
                    pos += 1;
                    Some(pos - 1)
                }
                None => return Err(Error::script(at, format!("too many arguments; usage: {sig}"))),
                Some((n, s)) => {
                    let i = names.iter().position(|p| p == n).filter(|&i| Some(i) != rest_at).ok_or_else(|| {
                        Error::script(
                            *s,
                            format!(
                                "{}: unknown argument '{n}'. {}usage: {sig}",
                                op.name,
                                did_you_mean(n, names.iter().copied())
                            ),
                        )
                    })?;
                    Some(i)
                }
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
                    ParamDefault::Opt(_) | ParamDefault::Rest => {}
                }
            }
        }
        Ok(Args { span, op: op.name, label: String::new(), slots, rest })
    }

    /// Refuses an allocation of `new_bytes` (output plus scratch space) if the eval would then
    /// hold more than `max_eval_bytes`: images and masks in variables, pipe baselines and
    /// `extra` (each counted once), plus encoded outputs waiting to be written.
    // ponytail: O(vars) scan per allocation; fine for scripts, track a running total if it shows up in profiles.
    pub(crate) fn reserve(&self, new_bytes: u64, span: Span, what: &str, extra: &[Value]) -> Result<(), Error> {
        let mut seen: Vec<*const ()> = Vec::new();
        let mut live = new_bytes;
        for v in self.vars.values().chain(&self.bases).chain(extra) {
            let (ptr, bytes) = match v {
                Value::Image(img) => (Rc::as_ptr(img).cast::<()>(), img.as_rgba8().len() as u64),
                Value::Mask(m) => (Arc::as_ptr(m).cast::<()>(), mask_bytes(m)),
                _ => continue,
            };
            if !seen.contains(&ptr) {
                seen.push(ptr);
                live += bytes;
            }
        }
        live += self.pending.iter().map(|p| p.bytes.len() as u64).sum::<u64>();
        if live > self.limits.max_eval_bytes {
            return Err(Error::script(
                span,
                format!(
                    "{what}: this eval would hold {live} bytes of images; max is {} (limit max_eval_bytes). \
                     split the work into several evals",
                    self.limits.max_eval_bytes
                ),
            ));
        }
        Ok(())
    }

    /// The comparison key of a would-be write target: canonical location, lower-cased.
    pub(crate) fn target_key(&self, path: &str) -> Result<PathBuf, String> {
        let t = self.sandbox.check_write(path)?;
        Ok(PathBuf::from(t.to_string_lossy().to_lowercase()))
    }
}

pub(crate) fn mask_bytes(m: &Mask) -> u64 {
    u64::from(m.width()) * u64::from(m.height())
}
