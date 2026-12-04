//! Evaluator: runs statements, collects deferred writes, builds the report.

use crate::lex::lex;
use crate::parse::{Arg, Expr, Stmt, parse};
use crate::{Error, Span, did_you_mean};
use pigment_core::{Image, Limits, Rect};
use pigment_io::Sandbox;
use std::collections::BTreeMap;

/// A runtime value.
#[derive(Clone, Debug)]
enum Value {
    Image(Image),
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

struct Ctx<'a> {
    sandbox: &'a Sandbox,
    limits: &'a Limits,
    vars: BTreeMap<String, Value>,
    lines: Vec<String>,
    /// Deferred writes: (display path, encoded bytes, width, height).
    pending: Vec<(String, Vec<u8>, u32, u32)>,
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

    fn image(&self, i: usize, name: &str) -> Result<&Image, Error> {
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

/// Runs `script` as one transaction inside `sandbox`. Files are written only if every
/// statement succeeds; on error nothing is written.
pub fn eval(script: &str, sandbox: &Sandbox, limits: &Limits) -> Result<Report, Error> {
    if script.len() > limits.max_script_bytes {
        return Err(Error {
            kind: crate::ErrorKind::Script,
            span: None,
            msg: format!(
                "script is {} bytes; max is {} (limit max_script_bytes)",
                script.len(),
                limits.max_script_bytes
            ),
        });
    }
    let stmts = parse(&lex(script)?)?;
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
    // Commit: every statement succeeded.
    let mut written = Vec::new();
    for (path, bytes, w, h) in ctx.pending {
        sandbox.write_file_atomic(&path, &bytes).map_err(|e| Error {
            kind: crate::ErrorKind::Io,
            span: None,
            msg: e,
        })?;
        ctx.lines.push(format!("wrote {path} {w}x{h}"));
        written.push(path);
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
}

/// Normalizes a script path for display: `/` separators.
fn show_path(p: &str) -> String {
    p.replace('\\', "/")
}

fn op_load(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let path = a.str(0, "path")?;
    let img = pigment_io::load(ctx.sandbox, path, ctx.limits).map_err(|e| Error::io(a.values[0].1, e))?;
    ctx.lines.push(format!("l{} load {} {}x{}", a.span.line, show_path(path), img.width(), img.height()));
    Ok(Value::Image(img))
}

fn op_crop(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let r = Rect { x: a.u32(1, "x")?, y: a.u32(2, "y")?, w: a.u32(3, "w")?, h: a.u32(4, "h")? };
    let out = img.crop(r).map_err(|e| Error::script(a.span, e))?;
    ctx.lines.push(format!("l{} crop {}x{} -> {r}", a.span.line, img.width(), img.height()));
    Ok(Value::Image(out))
}

fn op_save(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?.clone();
    let path = show_path(a.str(1, "path")?);
    // Validate the target and encode now, so a bad path fails before anything is written.
    ctx.sandbox.check_write(&path).map_err(|e| Error::io(a.values[1].1, e))?;
    let bytes = pigment_io::encode_for_path(&path, &img).map_err(|e| Error::io(a.values[1].1, e))?;
    ctx.pending.push((path, bytes, img.width(), img.height()));
    Ok(Value::Image(img))
}
