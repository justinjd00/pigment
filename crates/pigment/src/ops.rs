//! The op table: every function a script can call.

use crate::eval::{Args, Ctx, Named, Shape, Slot, Value, is_op, mask_bytes};
use crate::{Error, ErrorKind};
use pigment_core::{Image, Mask, Rect, check, edit, select};
use pigment_io::normalize_path;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamDefault {
    /// Must be given.
    Req,
    /// An int with this default.
    Int(i64),
    /// May be left out; the text says what that means.
    Opt(&'static str),
    /// Takes every remaining positional argument (at least zero).
    Rest,
}

pub(crate) struct Param(pub &'static str, pub ParamDefault);

impl Param {
    pub(crate) fn sig(&self) -> String {
        match self.1 {
            ParamDefault::Req => self.0.to_string(),
            ParamDefault::Int(n) => format!("{}={n}", self.0),
            ParamDefault::Opt(what) => format!("{}={what}", self.0),
            ParamDefault::Rest => format!("{}...", self.0),
        }
    }
}

pub(crate) struct Op {
    pub name: &'static str,
    pub params: &'static [Param],
    pub run: fn(&mut Ctx, &Args) -> Result<Value, Error>,
}

use ParamDefault::{Int, Opt, Req, Rest};

const fn p(name: &'static str, d: ParamDefault) -> Param {
    Param(name, d)
}

pub(crate) const OPS: &[Op] = &[
    Op { name: "all", params: &[], run: op_all },
    Op { name: "alpha", params: &[p("img", Req), p("min", Int(1)), p("max", Int(255))], run: op_alpha },
    Op { name: "bbox", params: &[p("x", Req), p("y", Req), p("w", Req), p("h", Req)], run: op_bbox },
    Op { name: "changed_max", params: &[p("n", Req)], run: op_changed_max },
    Op { name: "check", params: &[p("img", Req), p("checks", Rest), p("base", Opt("pipe head"))], run: op_check },
    Op { name: "color", params: &[p("img", Req), p("color", Req), p("tol", Int(0))], run: op_color },
    Op {
        name: "components",
        params: &[p("mask", Req), p("min", Int(1)), p("max", Opt("none")), p("conn", Int(8))],
        run: op_components,
    },
    Op { name: "crop", params: &[p("img", Req), p("x", Req), p("y", Req), p("w", Req), p("h", Req)], run: op_crop },
    Op {
        name: "flood",
        params: &[p("img", Req), p("x", Req), p("y", Req), p("tol", Int(0)), p("conn", Int(4))],
        run: op_flood,
    },
    Op { name: "grow", params: &[p("mask", Req), p("n", Int(1))], run: op_grow },
    Op { name: "lines", params: &[p("img", Req), p("dark", Int(96)), p("soft", Int(160))], run: op_lines },
    Op { name: "load", params: &[p("path", Req)], run: op_load },
    Op { name: "name", params: &[p("mask", Req), p("name", Req)], run: op_name },
    Op { name: "no_new_colors", params: &[], run: op_no_new_colors },
    Op { name: "palette", params: &[p("colors", Rest)], run: op_palette },
    Op { name: "palette_in", params: &[p("mask", Req), p("palette", Req), p("tol", Int(0))], run: op_palette_in },
    Op { name: "palette_map", params: &[p("img", Req), p("palette", Req), p("mask", Opt("all"))], run: op_palette_map },
    Op { name: "recolor", params: &[p("img", Req), p("mask", Req), p("to", Req)], run: op_recolor },
    Op { name: "save", params: &[p("img", Req), p("path", Req)], run: op_save },
    Op { name: "shrink", params: &[p("mask", Req), p("n", Int(1))], run: op_shrink },
    Op { name: "size_eq", params: &[p("w", Req), p("h", Req)], run: op_size_eq },
    Op { name: "unchanged_outside", params: &[p("mask", Req)], run: op_unchanged_outside },
];

/// Largest grow/shrink radius: no image side is longer.
const MAX_RADIUS: i64 = 32_768;

impl Args {
    fn slot(&self, i: usize) -> &Slot {
        self.slots[i].as_ref().expect("binding fills required and defaulted parameters")
    }

    fn type_err(&self, s: &Slot, name: &str, want: &str) -> Error {
        Error::script(s.span, format!("{}: {name} must be {want}, got {}", self.op, s.value.type_name()))
    }

    fn image_of(&self, s: &Slot, name: &str) -> Result<Rc<Image>, Error> {
        match &s.value {
            Value::Image(img) => Ok(img.clone()),
            _ => Err(self.type_err(s, name, "image")),
        }
    }

    fn image(&self, i: usize, name: &str) -> Result<Rc<Image>, Error> {
        self.image_of(self.slot(i), name)
    }

    fn int_in(&self, i: usize, name: &str, lo: i64, hi: i64) -> Result<i64, Error> {
        let s = self.slot(i);
        match s.value {
            Value::Int(n) if (lo..=hi).contains(&n) => Ok(n),
            Value::Int(n) => Err(Error::script(s.span, format!("{}: {name}={n} must be {lo}..={hi}", self.op))),
            _ => Err(self.type_err(s, name, "int")),
        }
    }

    fn u32(&self, i: usize, name: &str) -> Result<u32, Error> {
        Ok(self.int_in(i, name, 0, i64::from(u32::MAX))? as u32)
    }

    fn u8(&self, i: usize, name: &str) -> Result<u8, Error> {
        Ok(self.int_in(i, name, 0, 255)? as u8)
    }

    /// `conn` must be 4 or 8; returns whether diagonal neighbours connect.
    fn conn8(&self, i: usize) -> Result<bool, Error> {
        let s = self.slot(i);
        match s.value {
            Value::Int(4) => Ok(false),
            Value::Int(8) => Ok(true),
            Value::Int(n) => Err(Error::script(s.span, format!("{}: conn must be 4 or 8, got {n}", self.op))),
            _ => Err(self.type_err(s, "conn", "int")),
        }
    }

    fn str(&self, i: usize, name: &str) -> Result<&str, Error> {
        let s = self.slot(i);
        match &s.value {
            Value::Str(v) => Ok(v),
            _ => Err(self.type_err(s, name, "string")),
        }
    }

    fn color(&self, i: usize, name: &str) -> Result<[u8; 4], Error> {
        let s = self.slot(i);
        match s.value {
            Value::Color(c) => Ok(c),
            _ => Err(self.type_err(s, name, "colour")),
        }
    }

    fn palette(&self, i: usize) -> Result<Rc<Vec<[u8; 4]>>, Error> {
        let s = self.slot(i);
        match &s.value {
            Value::Palette(p) => Ok(p.clone()),
            _ => Err(self.type_err(s, "palette", "palette")),
        }
    }

    /// The mask argument `i`, which may be a sized mask or a shape.
    fn mask_slot(&self, i: usize) -> Result<&Slot, Error> {
        let s = self.slot(i);
        match s.value {
            Value::Mask(_) | Value::Shape(_) => Ok(s),
            _ => Err(self.type_err(s, "mask", "mask")),
        }
    }

    /// Every value bound to this call, for the memory budget.
    fn values(&self) -> Vec<Value> {
        self.slots.iter().flatten().chain(&self.rest).map(|s| s.value.clone()).collect()
    }

    fn reserve(&self, ctx: &Ctx, bytes: u64) -> Result<(), Error> {
        ctx.reserve(bytes, self.span, self.op, &self.values())
    }

    fn line(&self) -> u32 {
        self.span.line
    }
}

/// The mask in `s` at `w` x `h`: a sized mask must have that size; a shape is sized to it.
fn resolve(ctx: &Ctx, a: &Args, s: &Slot, w: u32, h: u32) -> Result<Arc<Mask>, Error> {
    match &s.value {
        Value::Mask(m) if (m.width(), m.height()) == (w, h) => Ok(m.clone()),
        Value::Mask(m) => Err(Error::script(
            s.span,
            format!("{}: mask is {}x{} but the image is {w}x{h}", a.op, m.width(), m.height()),
        )),
        Value::Shape(f) => {
            a.reserve(ctx, u64::from(w) * u64::from(h))?;
            Ok(Arc::new(f(w, h)?))
        }
        _ => Err(a.type_err(s, "mask", "mask")),
    }
}

fn pixels(img: &Image) -> u64 {
    u64::from(img.width()) * u64::from(img.height())
}

fn rgba_bytes(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h) * 4
}

/// "812 px in 20,18,56,60", or "0 px (empty)".
fn summary(m: &Mask) -> String {
    match m.bbox() {
        Some(r) => format!("{} px in {r}", m.count()),
        None => "0 px (empty)".into(),
    }
}

fn changed_text(base: &Image, out: &Image) -> String {
    match check::diff(base, out) {
        (n, Some(r)) => format!("{n} px changed in {r}"),
        _ => "0 px changed".into(),
    }
}

/// A selector result: one report line, the mask as the value.
fn selected(ctx: &mut Ctx, a: &Args, detail: &str, m: Mask) -> Value {
    ctx.lines.push(format!("l{} {}{detail} -> {}", a.line(), a.op, summary(&m)));
    Value::Mask(Arc::new(m))
}

/// Applies `f` to a mask argument: now for a sized mask (`scratch` bytes per pixel, report
/// line), later for a shape.
fn map_mask(
    ctx: &mut Ctx,
    a: &Args,
    detail: &str,
    scratch: u64,
    f: impl Fn(&Mask) -> Mask + Send + Sync + 'static,
) -> Result<Value, Error> {
    match &a.mask_slot(0)?.value {
        Value::Shape(s) => {
            let s = s.clone();
            Ok(Value::Shape(Arc::new(move |w, h| Ok(f(&s(w, h)?)))))
        }
        Value::Mask(m) => {
            a.reserve(ctx, mask_bytes(m) * scratch)?;
            let out = f(m);
            Ok(selected(ctx, a, detail, out))
        }
        _ => unreachable!("mask_slot checks the type"),
    }
}

fn op_load(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let path = normalize_path(a.str(0, "path")?);
    let at = a.slot(0).span;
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
        a.reserve(ctx, rgba_bytes(w, h))?;
    }
    let img = pigment_io::decode(&bytes, ctx.limits).map_err(|e| Error::io(at, format!("{path}: {e}")))?;
    ctx.lines.push(format!("l{} load {path} {}x{}", a.line(), img.width(), img.height()));
    Ok(Value::Image(Rc::new(img)))
}

fn op_crop(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let r = Rect { x: a.u32(1, "x")?, y: a.u32(2, "y")?, w: a.u32(3, "w")?, h: a.u32(4, "h")? };
    // Bounds are checked by crop; reserve only what a valid crop can allocate.
    if r.w <= img.width() && r.h <= img.height() {
        a.reserve(ctx, rgba_bytes(r.w, r.h))?;
    }
    let out = img.crop(r).map_err(|e| Error::script(a.span, e))?;
    ctx.lines.push(format!("l{} crop {}x{} -> {r}", a.line(), img.width(), img.height()));
    Ok(Value::Image(Rc::new(out)))
}

fn op_save(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let path = normalize_path(a.str(1, "path")?);
    let at = a.slot(1).span;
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
    a.reserve(ctx, bytes.len() as u64)?;
    ctx.pending.push(crate::eval::Pending { path, key, line: a.line(), bytes, w: img.width(), h: img.height() });
    Ok(Value::Image(img))
}

fn op_color(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, c, tol) = (a.image(0, "img")?, a.color(1, "color")?, a.u8(2, "tol")?);
    a.reserve(ctx, pixels(&img))?;
    let tol_text = if tol > 0 { format!(" tol={tol}") } else { String::new() };
    let detail = format!(" {}{tol_text}", crate::parse::color_text(c));
    Ok(selected(ctx, a, &detail, select::color(&img, c, tol)))
}

fn op_alpha(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, min, max) = (a.image(0, "img")?, a.u8(1, "min")?, a.u8(2, "max")?);
    a.reserve(ctx, pixels(&img))?;
    Ok(selected(ctx, a, &format!(" {min}..{max}"), select::alpha(&img, min, max)))
}

fn op_flood(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let (x, y, tol, conn8) = (a.u32(1, "x")?, a.u32(2, "y")?, a.u8(3, "tol")?, a.conn8(4)?);
    if x >= img.width() || y >= img.height() {
        return Err(Error::script(
            a.slot(1).span,
            format!("flood: seed {x},{y} is outside the {}x{} image", img.width(), img.height()),
        ));
    }
    a.reserve(ctx, pixels(&img) * 5)?; // mask + work stack (4 bytes per pixel at most)
    Ok(selected(ctx, a, &format!(" {x},{y}"), select::flood(&img, x, y, tol, conn8)))
}

fn op_lines(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, dark, soft) = (a.image(0, "img")?, a.u8(1, "dark")?, a.u8(2, "soft")?);
    if soft < dark {
        return Err(Error::script(a.slot(2).span, format!("lines: soft={soft} must be >= dark={dark}")));
    }
    a.reserve(ctx, pixels(&img) * 6)?; // lightness + mask + work stack
    Ok(selected(ctx, a, "", select::lines(&img, dark, soft)))
}

fn op_components(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let min = a.int_in(1, "min", 0, i64::MAX)? as u64;
    let max = match a.slots[2] {
        Some(_) => a.int_in(2, "max", 0, i64::MAX)? as u64,
        None => u64::MAX,
    };
    let conn8 = a.conn8(3)?;
    // mask + seen + work stack + one part (4 bytes per pixel each at most)
    map_mask(ctx, a, "", 10, move |m| m.components(min, max, conn8))
}

fn op_grow(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let n = a.int_in(1, "n", 0, MAX_RADIUS)? as u32;
    map_mask(ctx, a, &format!(" {n}"), 3, move |m| m.grow(n))
}

fn op_shrink(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let n = a.int_in(1, "n", 0, MAX_RADIUS)? as u32;
    map_mask(ctx, a, &format!(" {n}"), 5, move |m| m.shrink(n))
}

fn op_bbox(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let r = Rect { x: a.u32(0, "x")?, y: a.u32(1, "y")?, w: a.u32(2, "w")?, h: a.u32(3, "h")? };
    let span = a.span;
    let shape: Shape = Arc::new(move |w, h| Mask::from_rect(w, h, r).map_err(|e| Error::script(span, e)));
    Ok(Value::Shape(shape))
}

fn op_all(_: &mut Ctx, _: &Args) -> Result<Value, Error> {
    Ok(Value::Shape(Arc::new(|w, h| Ok(Mask::full(w, h)))))
}

fn op_recolor(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let ms = a.mask_slot(1)?;
    let to = a.color(2, "to")?;
    let m = resolve(ctx, a, ms, img.width(), img.height())?;
    a.reserve(ctx, rgba_bytes(img.width(), img.height()))?;
    let out = edit::recolor(&img, &m, [to[0], to[1], to[2]]);
    ctx.lines.push(format!("l{} recolor {}: {}", a.line(), ms.label, changed_text(&img, &out)));
    Ok(Value::Image(Rc::new(out)))
}

fn op_palette_map(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let pal = a.palette(1)?;
    let m = match &a.slots[2] {
        Some(_) => resolve(ctx, a, a.mask_slot(2)?, img.width(), img.height())?,
        None => {
            a.reserve(ctx, pixels(&img))?;
            Arc::new(Mask::full(img.width(), img.height()))
        }
    };
    a.reserve(ctx, rgba_bytes(img.width(), img.height()))?;
    let out = edit::palette_map(&img, &pal, &m);
    ctx.lines.push(format!("l{} palette_map: {}", a.line(), changed_text(&img, &out)));
    Ok(Value::Image(Rc::new(out)))
}

fn op_palette(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    if a.rest.is_empty() {
        return Err(Error::script(a.span, "palette: give at least one colour".into()));
    }
    let mut out = Vec::new();
    for s in &a.rest {
        match s.value {
            Value::Color(c) => out.push(c),
            _ => return Err(a.type_err(s, "every argument", "colour")),
        }
    }
    Ok(Value::Palette(Rc::new(out)))
}

fn op_name(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let ms = a.mask_slot(0)?;
    let n = a.str(1, "name")?;
    let at = a.slot(1).span;
    let valid = n.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && n.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !valid {
        return Err(Error::script(
            at,
            format!("name: '{n}' is not a valid name; use letters, digits and _, not starting with a digit"),
        ));
    }
    if is_op(n) {
        return Err(Error::script(at, format!("name: '{n}' is an op name; pick another name")));
    }
    let (named, what) = match &ms.value {
        Value::Mask(m) => (Named::Mask(m.clone()), summary(m)),
        Value::Shape(s) => (Named::Shape(s.clone()), "(sized when used)".to_string()),
        _ => unreachable!("mask_slot checks the type"),
    };
    let replaces = if ctx.session.has_mask(n) { " (replaces the session mask)" } else { "" };
    ctx.lines.push(format!("l{} name {n} {what}{replaces}", a.line()));
    ctx.vars.insert(n.to_string(), ms.value.clone());
    ctx.named.insert(n.to_string(), named);
    Ok(ms.value.clone())
}

/// A check, made by a check op and run by `check(...)`.
pub(crate) struct CheckSpec {
    /// The call as written, e.g. `unchanged_outside(face)`.
    label: String,
    kind: CheckKind,
}

enum CheckKind {
    UnchangedOutside(Slot),
    PaletteIn(Slot, Rc<Vec<[u8; 4]>>, u8),
    SizeEq(u32, u32),
    NoNewColors,
    ChangedMax(u64),
}

impl CheckSpec {
    fn op(&self) -> &str {
        self.label.split('(').next().unwrap_or_default()
    }

    fn needs_base(&self) -> bool {
        matches!(self.kind, CheckKind::UnchangedOutside(_) | CheckKind::NoNewColors | CheckKind::ChangedMax(_))
    }
}

fn check_value(a: &Args, kind: CheckKind) -> Value {
    Value::Check(Rc::new(CheckSpec { label: a.label.clone(), kind }))
}

fn op_unchanged_outside(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    Ok(check_value(a, CheckKind::UnchangedOutside(a.mask_slot(0)?.clone())))
}

fn op_palette_in(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    Ok(check_value(a, CheckKind::PaletteIn(a.mask_slot(0)?.clone(), a.palette(1)?, a.u8(2, "tol")?)))
}

fn op_size_eq(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    Ok(check_value(a, CheckKind::SizeEq(a.u32(0, "w")?, a.u32(1, "h")?)))
}

fn op_no_new_colors(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    Ok(check_value(a, CheckKind::NoNewColors))
}

fn op_changed_max(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    Ok(check_value(a, CheckKind::ChangedMax(a.int_in(0, "n", 0, i64::MAX)? as u64)))
}

fn op_check(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let base = match &a.slots[2] {
        Some(s) => Some(a.image_of(s, "base")?),
        None => match ctx.bases.last() {
            Some(Value::Image(b)) => Some(b.clone()),
            _ => None,
        },
    };
    if a.rest.is_empty() {
        return Err(Error::script(a.span, "check: give at least one check, e.g. check(unchanged_outside(m))".into()));
    }
    let mut specs = Vec::new();
    for s in &a.rest {
        match &s.value {
            Value::Check(c) => specs.push(c.clone()),
            _ => return Err(a.type_err(s, "every check", "check")),
        }
    }
    let mut failures = Vec::new();
    for c in &specs {
        let base = match (&base, c.needs_base()) {
            (_, false) => None,
            (None, true) => {
                return Err(Error::script(
                    a.span,
                    format!(
                        "check: {} needs a baseline: use check in a pipe (img | ... | check(...)) or pass base=<image>",
                        c.op()
                    ),
                ));
            }
            (Some(b), true) if Rc::ptr_eq(b, &img) => {
                return Err(Error::script(
                    a.span,
                    format!(
                        "check: {} compares the image with itself (nothing changed in this pipe); \
                         pass base=<the original image>",
                        c.op()
                    ),
                ));
            }
            (Some(b), true) => Some(b.clone()),
        };
        // Scratch: grown masks, colour lists and the colour bitset.
        a.reserve(ctx, pixels(&img) * 6 + (2 << 20))?;
        let (w, h) = (img.width(), img.height());
        let r = match &c.kind {
            CheckKind::UnchangedOutside(m) => {
                let base = base.as_deref().expect("needs_base");
                if (base.width(), base.height()) == (w, h) {
                    check::unchanged_outside(base, &img, resolve(ctx, a, m, w, h)?.as_ref())
                } else {
                    check::changed_max(base, &img, 0) // reports the size mismatch
                }
            }
            CheckKind::PaletteIn(m, pal, tol) => check::palette_in(&img, resolve(ctx, a, m, w, h)?.as_ref(), pal, *tol),
            CheckKind::SizeEq(cw, ch) => check::size_eq(&img, *cw, *ch),
            CheckKind::NoNewColors => check::no_new_colors(base.as_deref().expect("needs_base"), &img),
            CheckKind::ChangedMax(n) => check::changed_max(base.as_deref().expect("needs_base"), &img, *n),
        };
        if let Err(why) = r {
            failures.push(format!("check {} failed: {why}", c.label));
        }
    }
    if !failures.is_empty() {
        return Err(Error::new(ErrorKind::Check, Some(a.span), failures.join("\n")));
    }
    let names: Vec<&str> = specs.iter().map(|c| c.op()).collect();
    ctx.lines.push(format!("l{} check ok: {}", a.line(), names.join(" ")));
    Ok(Value::Image(img))
}
