//! Evaluator: runs statements, collects deferred writes, commits them, builds the report.

use crate::lex::lex;
use crate::parse::{Arg, Expr, Stmt, parse};
use crate::{Error, ErrorKind, Span, did_you_mean};
use pigment_core::{Image, Limits, Rect};
use pigment_io::{Sandbox, normalize_path};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

/// A runtime value. Images are shared, so naming or passing one never copies pixels.
#[derive(Clone, Debug)]
enum Value {
    Image(Rc<Image>),
    Int(i64),
    Str(String),
    #[allow(dead_code)] // read by colour ops from M1 on
    Color([u8; 4]),
}

impl Value {
    fn type_name(&self) -> &'static str {
        match self {
            Value::Image(_) => "image",
            Value::Int(_) => "int",
            Value::Str(_) => "string",
            Value::Color(_) => "colour",
        }
    }
}

/// One op: name, parameter names in positional order, implementation.
struct Op {
    name: &'static str,
    params: &'static [&'static str],
    run: fn(&mut Ctx, &Args) -> Result<Value, Error>,
}

const OPS: &[Op] = &[
    Op { name: "crop", params: &["img", "x", "y", "w", "h"], run: op_crop },
    Op { name: "load", params: &["path"], run: op_load },
    Op { name: "save", params: &["img", "path"], run: op_save },
];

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
struct Pending {
    path: String,
    /// Where the file will land, lower-cased for comparison (so `A.png` and `a.png` clash on
    /// every OS, as they would on Windows).
    key: PathBuf,
    line: u32,
    bytes: Vec<u8>,
    w: u32,
    h: u32,
}

struct Ctx<'a> {
    sandbox: &'a Sandbox,
    limits: &'a Limits,
    vars: BTreeMap<String, Value>,
    lines: Vec<String>,
    pending: Vec<Pending>,
    ops_run: usize,
}

/// Bound arguments of one call.
struct Args {
    span: Span,
    op: &'static str,
    values: Vec<(Value, Span)>,
}

impl Args {
    /// Binding guarantees every parameter has a value.
    fn get(&self, i: usize) -> &(Value, Span) {
        &self.values[i]
    }

    fn image(&self, i: usize, name: &str) -> Result<&Rc<Image>, Error> {
        match self.get(i) {
            (Value::Image(img), _) => Ok(img),
            (v, s) => Err(self.type_err(*s, name, "image", v)),
        }
    }

    fn int(&self, i: usize, name: &str) -> Result<i64, Error> {
        match self.get(i) {
            (Value::Int(n), _) => Ok(*n),
            (v, s) => Err(self.type_err(*s, name, "int", v)),
        }
    }

    fn u32(&self, i: usize, name: &str) -> Result<u32, Error> {
        let n = self.int(i, name)?;
        u32::try_from(n)
            .map_err(|_| Error::script(self.get(i).1, format!("{}: {name}={n} must be 0..={}", self.op, u32::MAX)))
    }

    fn str(&self, i: usize, name: &str) -> Result<&str, Error> {
        match self.get(i) {
            (Value::Str(s), _) => Ok(s),
            (v, s) => Err(self.type_err(*s, name, "string", v)),
        }
    }

    fn type_err(&self, span: Span, name: &str, want: &str, got: &Value) -> Error {
        Error::script(span, format!("{}: {name} must be {want}, got {}", self.op, got.type_name()))
    }
}

/// Runs `script` as one transaction inside `sandbox`.
///
/// Files are written only after every statement succeeded: all outputs are first written to
/// temp files, then renamed into place. If anything fails before the first rename, nothing
/// is written. If a rename itself fails (disk or permission trouble), the error lists the
/// files already written in [`Error::written`].
pub fn eval(script: &str, sandbox: &Sandbox, limits: &Limits) -> Result<Report, Error> {
    // Evaluation recurses once per nesting level (bounded by `max_depth`). Run it on a thread
    // with a fixed, generous stack so the depth limit holds whatever stack the caller has
    // (Windows main threads get only 1 MiB).
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("pigment-eval".into())
            .stack_size(EVAL_STACK_BYTES)
            .spawn_scoped(s, || eval_here(script, sandbox, limits))
            .map_err(|e| {
                Error::new(ErrorKind::Io, None, format!("cannot start eval thread: {}", pigment_io::io_msg(&e)))
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Stack for the eval thread: room for `max_depth` = 256 levels with margin, even in debug builds.
const EVAL_STACK_BYTES: usize = 64 * 1024 * 1024;

fn eval_here(script: &str, sandbox: &Sandbox, limits: &Limits) -> Result<Report, Error> {
    if script.len() > limits.max_script_bytes {
        return Err(crate::script_too_long(limits));
    }
    let script = script.strip_prefix('\u{feff}').unwrap_or(script);
    let stmts = parse(&lex(script)?, limits.max_depth)?;
    let mut ctx = Ctx { sandbox, limits, vars: BTreeMap::new(), lines: Vec::new(), pending: Vec::new(), ops_run: 0 };
    for st in &stmts {
        match st {
            Stmt::Assign { name, span, expr } => {
                if OPS.iter().any(|o| o.name == name) {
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
    commit(ctx)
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
    fn eval(&mut self, e: &Expr) -> Result<Value, Error> {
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
            Expr::Call { name, span, args } => self.call(name, *span, args)?,
        })
    }

    fn call(&mut self, name: &str, span: Span, args: &[Arg]) -> Result<Value, Error> {
        let op = OPS.iter().find(|o| o.name == name).ok_or_else(|| {
            let names: Vec<&str> = OPS.iter().map(|o| o.name).collect();
            Error::script(
                span,
                format!("unknown op '{name}'. {}valid: {}", did_you_mean(name, names.iter().copied()), names.join(" ")),
            )
        })?;
        self.ops_run += 1;
        if self.ops_run > self.limits.max_ops {
            return Err(Error::script(span, format!("more than {} op calls (limit max_ops)", self.limits.max_ops)));
        }
        let args = self.bind(op, span, args)?;
        (op.run)(self, &args)
    }

    /// Matches positional and named arguments to the op's parameters.
    fn bind(&mut self, op: &Op, span: Span, args: &[Arg]) -> Result<Args, Error> {
        let sig = format!("{}({})", op.name, op.params.join(", "));
        let mut slots: Vec<Option<(Value, Span)>> = vec![None; op.params.len()];
        for (i, a) in args.iter().enumerate() {
            let idx = match &a.name {
                None if i < op.params.len() => i,
                None => {
                    return Err(Error::script(a.value.span(), format!("too many arguments; usage: {sig}")));
                }
                Some((n, s)) => op.params.iter().position(|p| p == n).ok_or_else(|| {
                    Error::script(
                        *s,
                        format!(
                            "{}: unknown argument '{n}'. {}usage: {sig}",
                            op.name,
                            did_you_mean(n, op.params.iter().copied())
                        ),
                    )
                })?,
            };
            if slots[idx].is_some() {
                return Err(Error::script(a.value.span(), format!("{}: '{}' given twice", op.name, op.params[idx])));
            }
            let v = self.eval(&a.value)?;
            slots[idx] = Some((v, a.value.span()));
        }
        let mut values = Vec::new();
        for (i, s) in slots.into_iter().enumerate() {
            values.push(s.ok_or_else(|| {
                Error::script(span, format!("{}: missing argument '{}'; usage: {sig}", op.name, op.params[i]))
            })?);
        }
        Ok(Args { span, op: op.name, values })
    }

    /// Refuses an allocation of `new_bytes` if the eval would then hold more than
    /// `max_eval_bytes`: images in variables and in this call's arguments (each counted once),
    /// plus encoded outputs waiting to be written.
    // ponytail: O(vars) scan per allocation; fine for scripts, track a running total if it shows up in profiles.
    fn reserve(&self, new_bytes: u64, args: &Args) -> Result<(), Error> {
        let mut seen: Vec<*const Image> = Vec::new();
        let mut live = new_bytes;
        let images = self.vars.values().chain(args.values.iter().map(|(v, _)| v));
        for v in images {
            if let Value::Image(img) = v {
                let ptr = Rc::as_ptr(img);
                if !seen.contains(&ptr) {
                    seen.push(ptr);
                    live += img.as_rgba8().len() as u64;
                }
            }
        }
        live += self.pending.iter().map(|p| p.bytes.len() as u64).sum::<u64>();
        if live > self.limits.max_eval_bytes {
            return Err(Error::script(
                args.span,
                format!(
                    "{}: this eval would hold {live} bytes of images; max is {} (limit max_eval_bytes). \
                     split the work into several evals",
                    args.op, self.limits.max_eval_bytes
                ),
            ));
        }
        Ok(())
    }

    /// The comparison key of a would-be write target: canonical location, lower-cased.
    fn target_key(&self, path: &str) -> Result<PathBuf, String> {
        let t = self.sandbox.check_write(path)?;
        Ok(PathBuf::from(t.to_string_lossy().to_lowercase()))
    }
}

fn rgba_bytes(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h) * 4
}

fn op_load(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let path = normalize_path(a.str(0, "path")?);
    let at = a.values[0].1;
    if let Ok(key) = ctx.target_key(&path)
        && let Some(p) = ctx.pending.iter().find(|p| p.key == key)
    {
        return Err(Error::script(
            at,
            format!(
                "{path} is saved at l{} of this eval and not written yet; use that image's variable instead",
                p.line
            ),
        ));
    }
    let bytes =
        ctx.sandbox.read_file(&path, ctx.limits.max_file_bytes, "max_file_bytes").map_err(|e| Error::io(at, e))?;
    if let Some((w, h)) = pigment_io::peek_dims(&bytes) {
        ctx.limits.check_dims(w, h).map_err(|e| Error::io(at, format!("{path}: {e}")))?;
        ctx.reserve(rgba_bytes(w, h), a)?;
    }
    let img = pigment_io::decode(&bytes, ctx.limits).map_err(|e| Error::io(at, format!("{path}: {e}")))?;
    ctx.lines.push(format!("l{} load {path} {}x{}", a.span.line, img.width(), img.height()));
    Ok(Value::Image(Rc::new(img)))
}

fn op_crop(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let r = Rect { x: a.u32(1, "x")?, y: a.u32(2, "y")?, w: a.u32(3, "w")?, h: a.u32(4, "h")? };
    // Bounds are checked by crop; reserve only what a valid crop can allocate.
    if r.w <= img.width() && r.h <= img.height() {
        ctx.reserve(rgba_bytes(r.w, r.h), a)?;
    }
    let out = img.crop(r).map_err(|e| Error::script(a.span, e))?;
    ctx.lines.push(format!("l{} crop {}x{} -> {r}", a.span.line, img.width(), img.height()));
    Ok(Value::Image(Rc::new(out)))
}

fn op_save(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?.clone();
    let path = normalize_path(a.str(1, "path")?);
    let at = a.values[1].1;
    // Validate the target and encode now, so a bad path fails before anything is written.
    let key = ctx.target_key(&path).map_err(|e| Error::io(at, e))?;
    for p in &ctx.pending {
        if p.key == key {
            return Err(Error::script(at, format!("{path} is already saved at l{}; save each file once", p.line)));
        }
        if p.key.starts_with(&key) || key.starts_with(&p.key) {
            let (file, dir) = if key.starts_with(&p.key) { (&p.path, &path) } else { (&path, &p.path) };
            return Err(Error::script(at, format!("{dir} needs {file} to be a directory, but it is saved as a file")));
        }
    }
    let bytes = pigment_io::encode_for_path(&path, &img).map_err(|e| Error::io(at, e))?;
    ctx.reserve(bytes.len() as u64, a)?;
    ctx.pending.push(Pending { path, key, line: a.span.line, bytes, w: img.width(), h: img.height() });
    Ok(Value::Image(img))
}
