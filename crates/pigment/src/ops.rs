//! The op table: every function a script can call.

use crate::eval::{Args, Ctx, ImageV, MaskV, Pending, Shape, Slot, Value, is_op, mask_bytes};
use crate::{Error, ErrorKind};
use pigment_core::kernel::tables::{curves_lut, levels_lut};
use pigment_core::{Image, Mask, Rect, check, edit, kernel, select};
use pigment_io::normalize_path;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParamDefault {
    /// Must be given.
    Req,
    /// An int with this default.
    Int(i64),
    /// May be left out.
    Opt,
    /// Takes every remaining positional argument (at least zero).
    Rest,
}

pub(crate) struct Param(pub &'static str, pub ParamDefault);

impl Param {
    fn sig(&self) -> String {
        match self.1 {
            ParamDefault::Req => self.0.to_string(),
            ParamDefault::Int(n) => format!("{}={n}", self.0),
            ParamDefault::Opt => format!("[{}]", self.0),
            ParamDefault::Rest => format!("{}...", self.0),
        }
    }
}

pub(crate) struct Op {
    pub name: &'static str,
    pub params: &'static [Param],
    pub run: fn(&mut Ctx, &Args) -> Result<Value, Error>,
}

impl Op {
    /// `name(param, param=default, [optional], rest...)`
    pub(crate) fn usage(&self) -> String {
        format!("{}({})", self.name, self.params.iter().map(Param::sig).collect::<Vec<_>>().join(", "))
    }

    /// The call with its required parameters only: `diff_vs(ref)`.
    pub(crate) fn example(&self) -> String {
        let req: Vec<&str> = self.params.iter().filter(|p| p.1 == ParamDefault::Req).map(|p| p.0).collect();
        format!("{}({})", self.name, req.join(", "))
    }
}

/// The ops that build a check value for `check(...)`.
pub(crate) const CHECK_OPS: &[&str] =
    &["changed_max", "diff_vs", "no_new_colors", "palette_in", "size_eq", "unchanged_outside"];

use ParamDefault::{Int, Opt, Req, Rest};

const fn p(name: &'static str, d: ParamDefault) -> Param {
    Param(name, d)
}

pub(crate) const OPS: &[Op] = &[
    Op { name: "all", params: &[p("img", Opt)], run: op_all },
    Op { name: "alpha", params: &[p("img", Req), p("min", Int(1)), p("max", Int(255))], run: op_alpha },
    Op { name: "bbox", params: &[p("x", Req), p("y", Req), p("w", Req), p("h", Req)], run: op_bbox },
    Op { name: "blur", params: &[p("img", Req), p("sigma", Req), p("mask", Opt)], run: op_blur },
    Op { name: "changed_max", params: &[p("n", Req)], run: op_changed_max },
    Op { name: "check", params: &[p("img", Req), p("checks", Rest), p("base", Opt)], run: op_check },
    Op { name: "color", params: &[p("img", Req), p("color", Req), p("tol", Int(0))], run: op_color },
    Op {
        name: "components",
        params: &[p("mask", Req), p("min", Int(1)), p("max", Opt), p("conn", Int(8))],
        run: op_components,
    },
    Op {
        name: "composite",
        params: &[p("img", Req), p("top", Req), p("x", Int(0)), p("y", Int(0)), p("opacity", Int(100)), p("mask", Opt)],
        run: op_composite,
    },
    Op { name: "crop", params: &[p("img", Req), p("x", Req), p("y", Req), p("w", Req), p("h", Req)], run: op_crop },
    Op { name: "curves", params: &[p("img", Req), p("points", Rest), p("mask", Opt)], run: op_curves },
    Op { name: "diff_vs", params: &[p("ref", Req), p("tol", Int(0)), p("max", Int(0))], run: op_diff_vs },
    Op {
        name: "flood",
        params: &[p("img", Req), p("x", Req), p("y", Req), p("tol", Int(0)), p("conn", Int(4))],
        run: op_flood,
    },
    Op { name: "grow", params: &[p("mask", Req), p("n", Int(1))], run: op_grow },
    Op { name: "input", params: &[], run: op_input },
    Op {
        name: "levels",
        params: &[
            p("img", Req),
            p("in_lo", Int(0)),
            p("in_hi", Int(255)),
            p("gamma", Int(100)),
            p("out_lo", Int(0)),
            p("out_hi", Int(255)),
            p("mask", Opt),
        ],
        run: op_levels,
    },
    Op { name: "lines", params: &[p("img", Req), p("dark", Int(96)), p("soft", Int(160))], run: op_lines },
    Op { name: "load", params: &[p("path", Req)], run: op_load },
    Op { name: "name", params: &[p("mask", Req), p("name", Req)], run: op_name },
    Op { name: "no_new_colors", params: &[], run: op_no_new_colors },
    Op { name: "output", params: &[], run: op_output },
    Op { name: "palette", params: &[p("colors", Rest)], run: op_palette },
    Op { name: "palette_in", params: &[p("mask", Req), p("palette", Req), p("tol", Int(0))], run: op_palette_in },
    Op { name: "palette_map", params: &[p("img", Req), p("palette", Req), p("mask", Opt)], run: op_palette_map },
    Op { name: "recolor", params: &[p("img", Req), p("mask", Req), p("to", Req)], run: op_recolor },
    Op { name: "resize", params: &[p("img", Req), p("w", Opt), p("h", Opt)], run: op_resize },
    Op { name: "save", params: &[p("img", Req), p("path", Req), p("quality", Opt)], run: op_save },
    Op {
        name: "sharpen",
        params: &[p("img", Req), p("amount", Int(100)), p("sigma", Int(100)), p("threshold", Int(0)), p("mask", Opt)],
        run: op_sharpen,
    },
    Op { name: "shrink", params: &[p("mask", Req), p("n", Int(1))], run: op_shrink },
    Op { name: "size_eq", params: &[p("w", Req), p("h", Req)], run: op_size_eq },
    Op { name: "unchanged_outside", params: &[p("mask", Req)], run: op_unchanged_outside },
];

/// Largest grow/shrink radius: no image side is longer.
const MAX_RADIUS: i64 = 32_768;

/// Most colours in one palette (keeps palette ops linear in the image size).
const MAX_PALETTE: usize = 256;

impl Args {
    fn slot(&self, i: usize) -> &Slot {
        self.slots[i].as_ref().expect("binding fills required and defaulted parameters")
    }

    fn type_err(&self, s: &Slot, name: &str, want: &str) -> Error {
        Error::script(s.span, format!("{}: {name} must be {want}, got {}", self.op, s.value.type_name()))
    }

    fn image_of(&self, s: &Slot, name: &str) -> Result<ImageV, Error> {
        match &s.value {
            Value::Image(img) => Ok(img.clone()),
            _ => Err(self.type_err(s, name, "image")),
        }
    }

    fn image(&self, i: usize, name: &str) -> Result<ImageV, Error> {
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

    /// `lo` <= `hi`, for parameters that form a range.
    fn ordered(&self, i: usize, lo: (&str, u64), hi: (&str, u64)) -> Result<(), Error> {
        if lo.1 <= hi.1 {
            return Ok(());
        }
        Err(Error::script(self.slot(i).span, format!("{}: {}={} must be <= {}={}", self.op, lo.0, lo.1, hi.0, hi.1)))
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

    fn reserve(&self, ctx: &Ctx, bytes: u64) -> Result<(), Error> {
        ctx.reserve(bytes, self.span, self.op)
    }

    fn line(&self) -> u32 {
        self.span.line
    }
}

/// The mask in `s` at `w` x `h`: a sized mask must have that size; a shape is sized to it.
fn resolve(ctx: &Ctx, a: &Args, s: &Slot, w: u32, h: u32) -> Result<MaskV, Error> {
    match &s.value {
        Value::Mask(m) if (m.v.width(), m.v.height()) == (w, h) => Ok(m.clone()),
        Value::Mask(m) => Err(Error::script(
            s.span,
            format!("{}: mask is {}x{} but the image is {w}x{h}", a.op, m.v.width(), m.v.height()),
        )),
        Value::Shape(shape) => {
            a.reserve(ctx, u64::from(w) * u64::from(h))?;
            let m = shape.resolve(w, h).map_err(|e| Error::script(s.span, format!("{}: {e}", a.op)))?;
            Ok(ctx.hold_mask(Arc::new(m)))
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
    Value::Mask(ctx.hold_mask(Arc::new(m)))
}

/// Applies `f` to the sized mask in argument 0, with `scratch` bytes per pixel of work space
/// on top of the result.
fn map_mask(ctx: &mut Ctx, a: &Args, detail: &str, scratch: u64, f: impl Fn(&Mask) -> Mask) -> Result<Value, Error> {
    match &a.mask_slot(0)?.value {
        Value::Mask(m) => {
            a.reserve(ctx, mask_bytes(&m.v) * (1 + scratch))?;
            let out = f(&m.v);
            Ok(selected(ctx, a, detail, out))
        }
        _ => Err(Error::script(
            a.slot(0).span,
            format!(
                "{}: needs a mask with a size; bbox() and all() take theirs from an image: bbox(...) & all(img)",
                a.op
            ),
        )),
    }
}

/// " name=value" for each parameter that differs from its default.
fn non_default(a: &Args, params: &[(usize, &str, i64)]) -> String {
    params
        .iter()
        .filter_map(|&(i, name, def)| match a.slot(i).value {
            Value::Int(n) if n != def => Some(format!(" {name}={n}")),
            _ => None,
        })
        .collect()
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
                p.span.line
            ),
        ));
    }
    let max = ctx.limits.max_file_bytes;
    let len = ctx.sandbox.file_len(&path, max, "max_file_bytes").map_err(|e| Error::io(at, e))?;
    // The file is read before its header says what else to reserve.
    a.reserve(ctx, len)?;
    let bytes = ctx.sandbox.read_file(&path, max, "max_file_bytes").map_err(|e| Error::io(at, e))?;
    let io = |e: String| Error::io(at, format!("{path}: {e}"));
    let h = pigment_io::peek_header(&bytes).map_err(io)?;
    ctx.limits.check_dims(h.width, h.height).map_err(io)?;
    // The pixels, the decoder's scratch, and the file bytes held while it runs.
    let need = rgba_bytes(h.width, h.height) + h.scratch_bytes + bytes.len() as u64;
    if h.tables_bytes > 0 && ctx.reserve(need - h.tables_bytes, a.span, a.op).is_ok() {
        // Only the WebP lossless tables do not fit; splitting the eval would not help.
        let hint = "lossless WebP decoding reserves up to 300x the file size; convert it to PNG";
        ctx.reserve_hint(need, a.span, a.op, hint)?;
    }
    a.reserve(ctx, need)?;
    let img = pigment_io::decode_with_header(&bytes, &h).map_err(io)?;
    ctx.lines.push(format!("l{} load {path} {}x{}", a.line(), img.width(), img.height()));
    Ok(Value::Image(ctx.hold_image(img)))
}

fn op_crop(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let r = Rect { x: a.u32(1, "x")?, y: a.u32(2, "y")?, w: a.u32(3, "w")?, h: a.u32(4, "h")? };
    // Bounds are checked by crop; reserve only what a valid crop can allocate.
    if r.w <= img.v.width() && r.h <= img.v.height() {
        a.reserve(ctx, rgba_bytes(r.w, r.h))?;
    }
    let out = img.v.crop(r).map_err(|e| Error::script(a.span, e))?;
    ctx.lines.push(format!("l{} crop {}x{} -> {r}", a.line(), img.v.width(), img.v.height()));
    Ok(Value::Image(ctx.hold_image(out)))
}

/// `max(1, round(other * given / along))`, half up, without overflow.
fn keep_aspect(other: u32, given: u64, along: u32) -> u64 {
    let v = (2 * u128::from(other) * u128::from(given) + u128::from(along)) / (2 * u128::from(along));
    u64::try_from(v).unwrap_or(u64::MAX).max(1)
}

fn op_resize(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let max = i64::from(ctx.limits.max_side);
    let side = |i: usize, name: &str| match a.slots[i] {
        Some(_) => a.int_in(i, name, 1, max).map(|n| Some(n as u64)),
        None => Ok(None),
    };
    let (sw, sh) = (img.v.width(), img.v.height());
    let (dw, dh) = match (side(1, "w")?, side(2, "h")?) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, keep_aspect(sh, w, sw)),
        (None, Some(h)) => (keep_aspect(sw, h, sh), h),
        (None, None) => {
            return Err(Error::script(
                a.span,
                "resize: give w or h (or both); a missing side keeps the aspect ratio".into(),
            ));
        }
    };
    let too_big = |e: String| Error::script(a.span, format!("resize: result {e}"));
    let (Ok(dw), Ok(dh)) = (u32::try_from(dw), u32::try_from(dh)) else {
        return Err(too_big(format!("image is {dw}x{dh}; max side is {max} (limit max_side)")));
    };
    ctx.limits.check_dims(dw, dh).map_err(too_big)?;
    let line = format!("l{} resize {sw}x{sh} -> {dw}x{dh}", a.line());
    if (dw, dh) == (sw, sh) {
        ctx.lines.push(format!("{line} (same size, unchanged)"));
        return Ok(Value::Image(img));
    }
    let work = kernel::resize_work(sw, sh, dw, dh);
    a.reserve(ctx, work.bytes())?;
    let out = kernel::resize(&img.v, dw, dh, ctx.limits.max_threads, &work);
    ctx.lines.push(line);
    Ok(Value::Image(ctx.hold_image(out)))
}

/// The batch file's input path; only in a batch.
fn op_input(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    match ctx.batch {
        Some(f) => Ok(Value::Str(f.input.clone())),
        None => Err(Error::script(
            a.span,
            "input() works only in a batch: pigment eval script.pig --each \"pages/*.png\"".into(),
        )),
    }
}

/// The batch file's `--out` path; only in a batch that has `--out`.
fn op_output(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    match ctx.batch.and_then(|f| f.output.as_ref()) {
        Some(o) => Ok(Value::Str(o.clone())),
        None if ctx.batch.is_none() => Err(Error::script(
            a.span,
            "output() works only in a batch: pigment eval script.pig --each \"pages/*.png\" --out \"out/{stem}.png\""
                .into(),
        )),
        None => Err(Error::script(a.span, "output() needs --out, e.g. --out \"out/{stem}.png\"".into())),
    }
}

fn op_save(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let path = normalize_path(a.str(1, "path")?);
    let at = a.slot(1).span;
    // In a batch, each file writes its own output and nothing else.
    if let Some(f) = ctx.batch {
        match &f.output {
            None => {
                return Err(Error::script(
                    at,
                    "this batch has no --out, so the script cannot save; add --out \"out/{stem}.png\"".into(),
                ));
            }
            Some(out) if *out != path => {
                return Err(Error::script(
                    at,
                    format!(
                        "{path}: in a batch each file may save only to its own output \"{out}\"; use | save(output())"
                    ),
                ));
            }
            Some(_) => {}
        }
    }
    // Validate the target and encode now, so a bad path fails before anything is written.
    let key = ctx.target_key(&path).map_err(|e| Error::io(at, e))?;
    for p in &ctx.pending {
        if p.key == key {
            return Err(Error::script(at, format!("{path} is already saved at l{}; save each file once", p.span.line)));
        }
        if p.key.starts_with(&key) || key.starts_with(&p.key) {
            let (file, dir) = if key.starts_with(&p.key) { (&p.path, &path) } else { (&path, &p.path) };
            return Err(Error::script(at, format!("{dir} needs {file} to be a directory, but it is saved as a file")));
        }
    }
    let (w, h) = (img.v.width(), img.v.height());
    let f = pigment_io::output_format(&path, None).map_err(|e| Error::io(at, e))?;
    let quality = match &a.slots[2] {
        None => None,
        Some(s) => {
            let Value::Int(q) = s.value else { return Err(a.type_err(s, "quality", "int")) };
            pigment_io::output_format(&path, Some(q)).map_err(|e| Error::script(s.span, e))?;
            Some(q as u8) // 1..=100, checked above
        }
    };
    // Encoders allocate as they go: check their worst case before starting one.
    a.reserve(ctx, pigment_io::encode_scratch(f, w, h))?;
    let enc = pigment_io::encode_for_path(&path, &img.v, quality).map_err(|e| Error::io(at, e))?;
    a.reserve(ctx, enc.bytes.capacity() as u64)?;
    let bytes = ctx.hold_bytes(enc.bytes);
    ctx.pending.push(Pending { path, key, span: at, bytes, w, h, note: enc.note });
    Ok(Value::Image(img))
}

fn op_color(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, c, tol) = (a.image(0, "img")?, a.color(1, "color")?, a.u8(2, "tol")?);
    a.reserve(ctx, pixels(&img.v))?;
    let detail = format!(" {}{}", crate::parse::color_text(c), non_default(a, &[(2, "tol", 0)]));
    Ok(selected(ctx, a, &detail, select::color(&img.v, c, tol)))
}

fn op_alpha(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, min, max) = (a.image(0, "img")?, a.u8(1, "min")?, a.u8(2, "max")?);
    a.ordered(1, ("min", min.into()), ("max", max.into()))?;
    a.reserve(ctx, pixels(&img.v))?;
    Ok(selected(ctx, a, &format!(" {min}..{max}"), select::alpha(&img.v, min, max)))
}

fn op_flood(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let (x, y, tol, conn8) = (a.u32(1, "x")?, a.u32(2, "y")?, a.u8(3, "tol")?, a.conn8(4)?);
    if x >= img.v.width() || y >= img.v.height() {
        return Err(Error::script(
            a.slot(1).span,
            format!("flood: seed {x},{y} is outside the {}x{} image", img.v.width(), img.v.height()),
        ));
    }
    a.reserve(ctx, pixels(&img.v) * 5)?; // mask + work stack (4 bytes per pixel, allocated once)
    let detail = format!(" {x},{y}{}", non_default(a, &[(3, "tol", 0), (4, "conn", 4)]));
    Ok(selected(ctx, a, &detail, select::flood(&img.v, x, y, tol, conn8)))
}

fn op_lines(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, dark, soft) = (a.image(0, "img")?, a.u8(1, "dark")?, a.u8(2, "soft")?);
    a.ordered(2, ("dark", dark.into()), ("soft", soft.into()))?;
    a.reserve(ctx, pixels(&img.v) * 6)?; // lightness + mask + work stack
    let detail = non_default(a, &[(1, "dark", 96), (2, "soft", 160)]);
    Ok(selected(ctx, a, &detail, select::lines(&img.v, dark, soft)))
}

fn op_components(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let min = a.int_in(1, "min", 0, i64::MAX)? as u64;
    let max = match a.slots[2] {
        Some(_) => a.int_in(2, "max", 0, i64::MAX)? as u64,
        None => u64::MAX,
    };
    a.ordered(1, ("min", min), ("max", max))?;
    let conn8 = a.conn8(3)?;
    let mut detail = non_default(a, &[(1, "min", 1), (3, "conn", 8)]);
    if max != u64::MAX {
        detail += &format!(" max={max}");
    }
    // seen + work stack + one part (4 bytes per pixel each, allocated once)
    map_mask(ctx, a, &detail, 9, move |m| m.components(min, max, conn8))
}

fn op_grow(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let n = a.int_in(1, "n", 0, MAX_RADIUS)? as u32;
    map_mask(ctx, a, &format!(" {n}"), 2, move |m| m.grow(n))
}

fn op_shrink(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let n = a.int_in(1, "n", 0, MAX_RADIUS)? as u32;
    map_mask(ctx, a, &format!(" {n}"), 4, move |m| m.shrink(n))
}

fn op_bbox(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let r = Rect { x: a.u32(0, "x")?, y: a.u32(1, "y")?, w: a.u32(2, "w")?, h: a.u32(3, "h")? };
    Ok(Value::Shape(Shape { rect: Some(r), inverted: false }))
}

fn op_all(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    match &a.slots[0] {
        None => Ok(Value::Shape(Shape { rect: None, inverted: false })),
        Some(s) => {
            let img = a.image_of(s, "img")?;
            a.reserve(ctx, pixels(&img.v))?;
            Ok(Value::Mask(ctx.hold_mask(Arc::new(Mask::full(img.v.width(), img.v.height())))))
        }
    }
}

fn op_recolor(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let ms = a.mask_slot(1)?;
    let to = a.color(2, "to")?;
    let m = resolve(ctx, a, ms, img.v.width(), img.v.height())?;
    a.reserve(ctx, rgba_bytes(img.v.width(), img.v.height()))?;
    let out = edit::recolor(&img.v, &m.v, [to[0], to[1], to[2]]);
    ctx.lines.push(format!("l{} recolor {}: {}", a.line(), ms.label, changed_text(&img.v, &out)));
    Ok(Value::Image(ctx.hold_image(out)))
}

/// The optional mask argument `i` sized to `img` (all of it when left out), and its label
/// for the report: `" <label>"` when given, `""` otherwise.
fn opt_mask(ctx: &Ctx, a: &Args, i: usize, img: &Image) -> Result<(MaskV, String), Error> {
    let (ms, label) = match &a.slots[i] {
        Some(_) => {
            let s = a.mask_slot(i)?;
            (s.clone(), format!(" {}", s.label))
        }
        None => {
            let all = Value::Shape(Shape { rect: None, inverted: false });
            (Slot { value: all, span: a.span, label: "all()".into() }, String::new())
        }
    };
    Ok((resolve(ctx, a, &ms, img.width(), img.height())?, label))
}

fn op_palette_map(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let pal = a.palette(1)?;
    let (m, _) = opt_mask(ctx, a, 2, &img.v)?;
    a.reserve(ctx, rgba_bytes(img.v.width(), img.v.height()))?;
    let out = edit::palette_map(&img.v, &pal, &m.v, ctx.limits.max_threads);
    ctx.lines.push(format!("l{} palette_map: {}", a.line(), changed_text(&img.v, &out)));
    Ok(Value::Image(ctx.hold_image(out)))
}

/// `sigma` in hundredths of a pixel, 30..=2000 (a chosen floor: 0.25-0.29 px still changes a
/// few levels); below 30 the error teaches the unit.
fn sigma(a: &Args, i: usize) -> Result<u32, Error> {
    let s = a.slot(i);
    if let Value::Int(n) = s.value
        && (0..30).contains(&n)
    {
        return Err(Error::script(
            s.span,
            format!(
                "{}: sigma={n} is 0.{n:02} px; sigma is in hundredths of a pixel and must be 30..=2000 \
                 (sigma=150 is 1.5 px)",
                a.op
            ),
        ));
    }
    Ok(a.int_in(i, "sigma", 30, 2000)? as u32)
}

/// "sigma=150 (1.50 px)"
fn sigma_text(sigma: u32) -> String {
    format!("sigma={sigma} ({}.{:02} px)", sigma / 100, sigma % 100)
}

fn op_blur(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let s = sigma(a, 1)?;
    let (m, label) = opt_mask(ctx, a, 2, &img.v)?;
    let work = kernel::blur_work(img.v.width(), img.v.height(), s);
    a.reserve(ctx, work.bytes())?;
    let out = kernel::blur(&img.v, s, &m.v, ctx.limits.max_threads, &work);
    ctx.lines.push(format!("l{} blur{label} {}: {}", a.line(), sigma_text(s), changed_text(&img.v, &out)));
    Ok(Value::Image(ctx.hold_image(out)))
}

fn op_sharpen(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let amount = a.int_in(1, "amount", 0, 1000)? as u32;
    let s = sigma(a, 2)?;
    let threshold = a.u8(3, "threshold")?;
    let (m, label) = opt_mask(ctx, a, 4, &img.v)?;
    let work = kernel::blur_work(img.v.width(), img.v.height(), s);
    a.reserve(ctx, work.bytes())?;
    let out = kernel::sharpen(&img.v, amount, s, threshold, &m.v, ctx.limits.max_threads, &work);
    let detail = format!(
        "{label}{} {}{}",
        non_default(a, &[(1, "amount", 100)]),
        sigma_text(s),
        non_default(a, &[(3, "threshold", 0)])
    );
    ctx.lines.push(format!("l{} sharpen{detail}: {}", a.line(), changed_text(&img.v, &out)));
    Ok(Value::Image(ctx.hold_image(out)))
}

/// `lut` applied to the visible pixels of `img` under the optional mask in argument `mask_i`;
/// the report line shows `detail` after the op name and mask label.
fn lut_op(ctx: &mut Ctx, a: &Args, img: &ImageV, lut: &[u8; 256], mask_i: usize, detail: &str) -> Result<Value, Error> {
    let (m, label) = opt_mask(ctx, a, mask_i, &img.v)?;
    a.reserve(ctx, rgba_bytes(img.v.width(), img.v.height()) + 256)?;
    let out = edit::apply_lut(&img.v, lut, &m.v, ctx.limits.max_threads);
    ctx.lines.push(format!("l{} {}{label}{detail}: {}", a.line(), a.op, changed_text(&img.v, &out)));
    Ok(Value::Image(ctx.hold_image(out)))
}

fn op_levels(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let (in_lo, in_hi) = (a.u8(1, "in_lo")?, a.u8(2, "in_hi")?);
    if in_lo >= in_hi {
        return Err(Error::script(a.slot(1).span, format!("levels: in_lo={in_lo} must be < in_hi={in_hi}")));
    }
    let g = a.slot(3);
    if let Value::Int(n) = g.value
        && (0..10).contains(&n)
    {
        return Err(Error::script(
            g.span,
            format!("levels: gamma={n} is 0.{n:02}; gamma is in hundredths (gamma=80 is 0.8) and must be 10..=1000"),
        ));
    }
    let gamma = a.int_in(3, "gamma", 10, 1000)? as u32;
    let (out_lo, out_hi) = (a.u8(4, "out_lo")?, a.u8(5, "out_hi")?);
    let detail =
        non_default(a, &[(1, "in_lo", 0), (2, "in_hi", 255), (3, "gamma", 100), (4, "out_lo", 0), (5, "out_hi", 255)]);
    lut_op(ctx, a, &img, &levels_lut(in_lo, in_hi, gamma, out_lo, out_hi), 6, &detail)
}

fn op_curves(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let mut v = Vec::with_capacity(a.rest.len());
    for (k, s) in a.rest.iter().enumerate() {
        let name = if k % 2 == 0 { "x" } else { "y" };
        match &s.value {
            Value::Int(n) if (0..=255).contains(n) => v.push(*n as u8),
            Value::Int(n) => return Err(Error::script(s.span, format!("curves: {name}={n} must be 0..=255"))),
            Value::Mask(_) | Value::Shape(_) => {
                return Err(Error::script(
                    s.span,
                    format!("curves: points must be ints, got mask; give a mask by name: mask={}", s.label),
                ));
            }
            other => {
                return Err(Error::script(s.span, format!("curves: points must be ints, got {}", other.type_name())));
            }
        }
    }
    if v.len() % 2 == 1 {
        let last = a.rest.last().expect("odd count").span;
        return Err(Error::script(last, format!("curves: points are x,y pairs; got {} numbers", v.len())));
    }
    if v.len() < 4 {
        return Err(Error::script(
            a.span,
            "curves: give at least 2 points as x,y pairs, e.g. curves(img, 0,0, 128,150, 255,255)".into(),
        ));
    }
    let pts: Vec<(u8, u8)> = v.as_chunks::<2>().0.iter().map(|&[x, y]| (x, y)).collect();
    for k in 1..pts.len() {
        if pts[k].0 <= pts[k - 1].0 {
            return Err(Error::script(
                a.rest[2 * k].span,
                format!("curves: x={} must be greater than the previous point's x={}", pts[k].0, pts[k - 1].0),
            ));
        }
    }
    let text: Vec<String> = pts.iter().map(|(x, y)| format!("{x},{y}")).collect();
    let detail = format!(" {}", crate::clip(&text.join(" "), 48));
    lut_op(ctx, a, &img, &curves_lut(&pts), 2, &detail)
}

/// The largest `x`/`y` offset of a composite: 2^31 either way.
const MAX_OFFSET: i64 = 1 << 31;

fn op_composite(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let (img, top) = (a.image(0, "img")?, a.image(1, "top")?);
    let (x, y) = (a.int_in(2, "x", -MAX_OFFSET, MAX_OFFSET)?, a.int_in(3, "y", -MAX_OFFSET, MAX_OFFSET)?);
    let opacity = a.int_in(4, "opacity", 0, 100)? as u32;
    let (m, label) = opt_mask(ctx, a, 5, &img.v)?;
    a.reserve(ctx, rgba_bytes(img.v.width(), img.v.height()))?;
    let out = edit::composite(&img.v, &top.v, x, y, opacity, &m.v)
        .map_err(|e| Error::script(a.span, format!("composite: {e}")))?;
    // The mask goes last here, so it cannot be read as the top image.
    let mask = if label.is_empty() { String::new() } else { format!(" mask={}", label.trim_start()) };
    ctx.lines.push(format!(
        "l{} composite {} at {x},{y}{}{mask}: {}",
        a.line(),
        a.slot(1).label,
        non_default(a, &[(4, "opacity", 100)]),
        changed_text(&img.v, &out)
    ));
    Ok(Value::Image(ctx.hold_image(out)))
}

fn op_palette(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    if a.rest.is_empty() {
        return Err(Error::script(a.span, "palette: give at least one colour".into()));
    }
    if a.rest.len() > MAX_PALETTE {
        return Err(Error::script(
            a.rest[MAX_PALETTE].span,
            format!("palette: at most {MAX_PALETTE} colours, got {}", a.rest.len()),
        ));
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
            format!(
                "name: '{}' is not a valid name; use letters, digits and _, not starting with a digit",
                crate::clip(n, 40)
            ),
        ));
    }
    if is_op(n) {
        return Err(Error::script(at, format!("name: '{n}' is an op name; pick another name")));
    }
    let what = match &ms.value {
        Value::Mask(m) => summary(&m.v),
        _ => "(sized when used)".to_string(),
    };
    let replaces = if ctx.session.has_mask(n) { " (replaces the session mask)" } else { "" };
    ctx.lines.push(format!("l{} name {n} {what}{replaces}", a.line()));
    ctx.vars.insert(n.to_string(), ms.value.clone());
    ctx.named.insert(n.to_string(), ms.value.clone());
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
    /// The reference is held, so it counts toward the budget while the check lives.
    DiffVs(ImageV, u8, u64),
}

impl CheckSpec {
    fn op(&self) -> &str {
        self.label.split('(').next().unwrap_or_default()
    }

    fn needs_base(&self) -> bool {
        matches!(self.kind, CheckKind::UnchangedOutside(_) | CheckKind::NoNewColors | CheckKind::ChangedMax(_))
    }

    fn mask(&self) -> Option<&Slot> {
        match &self.kind {
            CheckKind::UnchangedOutside(m) | CheckKind::PaletteIn(m, ..) => Some(m),
            _ => None,
        }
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

fn op_diff_vs(_: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let kind = CheckKind::DiffVs(a.image(0, "ref")?, a.u8(1, "tol")?, a.int_in(2, "max", 0, i64::MAX)? as u64);
    Ok(check_value(a, kind))
}

fn op_check(ctx: &mut Ctx, a: &Args) -> Result<Value, Error> {
    let img = a.image(0, "img")?;
    let (base, explicit) = match &a.slots[2] {
        Some(s) => (Some(a.image_of(s, "base")?), true),
        None => match &a.base {
            Some(Value::Image(b)) => (Some(b.clone()), false),
            _ => (None, false),
        },
    };
    if a.rest.is_empty() {
        return Err(Error::script(a.span, "check: give at least one check, e.g. check(unchanged_outside(m))".into()));
    }
    // Validate every check before running any, so a usage error never hides a failure.
    let (w, h) = (img.v.width(), img.v.height());
    let mut plan: Vec<(Rc<CheckSpec>, Option<MaskV>)> = Vec::new();
    for s in &a.rest {
        let Value::Check(c) = &s.value else {
            return Err(a.type_err(s, "every check", "check"));
        };
        ctx.count_op(s.span)?;
        if c.needs_base() {
            match &base {
                None => {
                    return Err(Error::script(
                        a.span,
                        format!(
                            "check: {} needs a baseline: use check in a pipe (img | ... | check(...)) or pass base=<image>",
                            c.op()
                        ),
                    ));
                }
                Some(b) if Rc::ptr_eq(b, &img) => {
                    let why = if explicit {
                        "(base= is the checked image)"
                    } else {
                        "(nothing changed in this pipe); pass base=<the original image>"
                    };
                    return Err(Error::script(
                        a.span,
                        format!("check: {} compares the image with itself {why}", c.op()),
                    ));
                }
                Some(_) => {}
            }
        }
        let m = match c.mask() {
            Some(ms) => Some(resolve(ctx, a, ms, w, h)?),
            None => None,
        };
        plan.push((c.clone(), m));
    }
    let mut failures = Vec::new();
    for (c, m) in &plan {
        // Work space: the sorted colour list or grown masks, and the colour bitset.
        a.reserve(ctx, pixels(&img.v) * 4 + (2 << 20))?;
        let base = base.as_ref().map(|b| &b.v);
        let need = || base.expect("validated above");
        let r = match &c.kind {
            CheckKind::UnchangedOutside(_) => {
                let (b, m) = (need(), &m.as_ref().expect("resolved").v);
                if (b.width(), b.height()) == (w, h) {
                    check::unchanged_outside(b, &img.v, m)
                } else {
                    check::changed_max(b, &img.v, 0) // reports the size mismatch
                }
            }
            CheckKind::PaletteIn(_, pal, tol) => check::palette_in(&img.v, &m.as_ref().expect("resolved").v, pal, *tol),
            CheckKind::SizeEq(cw, ch) => check::size_eq(&img.v, *cw, *ch),
            CheckKind::NoNewColors => check::no_new_colors(need(), &img.v),
            CheckKind::ChangedMax(n) => check::changed_max(need(), &img.v, *n),
            CheckKind::DiffVs(r, tol, max) => check::diff_vs(&img.v, &r.v, *tol, *max),
        };
        if let Err(why) = r {
            failures.push(format!("check {} failed: {why}", c.label));
        }
    }
    if !failures.is_empty() {
        return Err(Error::new(ErrorKind::Check, Some(a.span), failures.join("\n")));
    }
    let names: Vec<&str> = plan.iter().map(|(c, _)| c.op()).collect();
    ctx.lines.push(format!("l{} check ok: {}", a.line(), names.join(" ")));
    Ok(Value::Image(img))
}
