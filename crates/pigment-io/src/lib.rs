//! Pigment I/O: the filesystem sandbox and image codecs.
//!
//! Every path a script names goes through [`Sandbox`]. Every image is read in two steps:
//! [`peek_header`] reads its size and the decoder's scratch from the header, the caller checks
//! both against [`pigment_core::Limits`] and its memory budget, and only then
//! [`decode_with_header`] runs the decoder, held to exactly that header.
#![forbid(unsafe_code)]

mod codec;
mod header;
mod sandbox;

pub use codec::encode_png;
pub use header::{Format, Header, peek_header};
pub use sandbox::{Sandbox, StagedWrite, fold_case, io_msg, normalize_path};

/// Raw codec entry points, exposed only for the determinism tests (`det_*`). Not a stable
/// API: `load` and `save` reach these codecs through [`decode_with_header`] and
/// [`encode_for_path`].
#[doc(hidden)]
pub mod det {
    pub use crate::codec::{CappedVec, WEBP_MAX_SIDE, decode_jpeg_raw, decode_webp_raw, encode_jpeg, encode_webp};
}

use pigment_core::{Image, Limits, Rect};
use std::panic::{AssertUnwindSafe, catch_unwind};

const MIB: u64 = 1 << 20;

/// Reads and decodes the image at `path` (sandboxed, size-limited).
pub fn load(sandbox: &Sandbox, path: &str, limits: &Limits) -> Result<Image, String> {
    let bytes = sandbox.read_file(path, limits.max_file_bytes, "max_file_bytes")?;
    decode(&bytes, limits).map_err(|e| format!("{path}: {e}"))
}

/// Decodes image bytes, picking the codec from the file signature: [`peek_header`], the
/// size limits, then [`decode_with_header`].
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Image, String> {
    let h = peek_header(bytes)?;
    limits.check_dims(h.width, h.height)?;
    decode_with_header(bytes, &h)
}

/// Runs `f`, turning a panic inside a codec into an error. (An out-of-memory abort is not a
/// panic; the header checks exist so that it cannot happen.)
fn guarded<T>(on_panic: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(on_panic.to_string()))
}

/// Decodes `bytes` to RGBA8. The decoder is bounded by `h` (from [`peek_header`]) and must
/// find exactly its size, channels and alpha before it allocates the pixels.
pub fn decode_with_header(bytes: &[u8], h: &Header) -> Result<Image, String> {
    let (w, ht) = (h.width, h.height);
    let px = match h.format {
        Format::Png => guarded("bad png: decoder failed", || codec::decode_png(bytes, w, ht))?,
        Format::Jpeg => guarded("bad jpeg: decoder failed", || codec::decode_jpeg(bytes, w, ht, Some(h.channels)))?.3,
        Format::Webp => guarded("bad webp: decoder failed", || codec::decode_webp(bytes, Some((w, ht, h.alpha))))?.3,
    };
    Image::from_rgba8(w, ht, px)
}

/// The output format for `path`, from its extension (any case), with the `quality` rules:
/// only JPEG takes a quality, and it must be 1..=100.
pub fn output_format(path: &str, quality: Option<i64>) -> Result<Format, String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let f = match ext.as_str() {
        "png" => Format::Png,
        "jpg" | "jpeg" => Format::Jpeg,
        "webp" => Format::Webp,
        "" => return Err(format!("{}: no file extension; use .png, .jpg, .jpeg or .webp", clip(path, 120))),
        _ => {
            return Err(format!(
                "{}: unsupported output extension '.{}' (supported: .png, .jpg, .jpeg, .webp)",
                clip(path, 120),
                clip(&ext, 20)
            ));
        }
    };
    match quality {
        Some(_) if f != Format::Jpeg => {
            Err("save: quality applies to .jpg/.jpeg only; .png and .webp are lossless".into())
        }
        Some(q) if !(1..=100).contains(&q) => Err(format!("save: quality must be 1..100, got {q}")),
        _ => Ok(f),
    }
}

/// `s` cut to at most `max` characters, with "..." when cut, so an error stays short.
fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 3).collect::<String>() + "..." }
}

/// The largest JPEG file Pigment writes for `px` pixels. Measured worst case: 4.1 bytes per
/// pixel (q100 4:4:4 noise); 64 KiB covers the headers and tables of tiny images.
fn jpeg_cap(px: u64) -> u64 {
    6 * px + 64 * 1024
}

/// Bytes an encoder may hold while encoding a `w` x `h` image, output included (measured
/// bounds, decision 14, counting old and new buffer while one grows): PNG 17 per pixel, WebP
/// 16, JPEG twice its output cap (the capped buffer, then its shrink to the file size); plus
/// 1 MiB.
pub fn encode_scratch(f: Format, w: u32, h: u32) -> u64 {
    let px = u64::from(w) * u64::from(h);
    match f {
        Format::Png => 17 * px + MIB,
        Format::Webp => 16 * px + MIB,
        Format::Jpeg => 2 * jpeg_cap(px) + MIB,
    }
}

/// An encoded file, and a note for the report when the file is lossy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encoded {
    pub bytes: Vec<u8>,
    pub note: Option<String>,
}

/// JPEG output quality when `save` gives none.
const JPEG_QUALITY: u8 = 90;

/// Encodes `img` in the format named by `path`'s extension. JPEG is 4:4:4 baseline at
/// `quality` (default 90) and refuses images with any pixel that is not opaque.
pub fn encode_for_path(path: &str, img: &Image, quality: Option<u8>) -> Result<Encoded, String> {
    let at = |e: String| format!("{path}: {e}");
    match output_format(path, quality.map(i64::from))? {
        Format::Png => {
            let bytes = guarded("png encode: encoder failed", || encode_png(img)).map_err(at)?;
            Ok(Encoded { bytes, note: None })
        }
        Format::Jpeg => {
            opaque_for_jpeg(path, img)?;
            let q = quality.unwrap_or(JPEG_QUALITY);
            let px = u64::from(img.width()) * u64::from(img.height());
            let cap = usize::try_from(jpeg_cap(px)).map_err(|_| at("image too large for jpeg".into()))?;
            let bytes = guarded("jpeg encode: encoder failed", || codec::encode_jpeg(img, q, cap)).map_err(at)?;
            let note = format!("jpeg q{q} 4:4:4 (lossy: file pixels differ from the checked image)");
            Ok(Encoded { bytes, note: Some(note) })
        }
        Format::Webp => {
            let bytes = guarded("webp encode: encoder failed", || codec::encode_webp(img)).map_err(at)?;
            Ok(Encoded { bytes, note: None })
        }
    }
}

/// JPEG has no alpha channel: every pixel must be opaque. The error lists the count, the
/// bounding box and the first coordinates, like a failed check.
fn opaque_for_jpeg(path: &str, img: &Image) -> Result<(), String> {
    const SHOW: usize = 8;
    let w = img.width() as usize;
    let clear = || img.as_rgba8().as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] != 255).map(|(i, _)| i);
    let n = clear().count();
    if n == 0 {
        return Ok(());
    }
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for i in clear() {
        let (x, y) = (i % w, i / w);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    let r = Rect { x: x0 as u32, y: y0 as u32, w: (x1 - x0 + 1) as u32, h: (y1 - y0 + 1) as u32 };
    let coords: Vec<String> = clear().take(SHOW).map(|i| format!("{},{}", i % w, i / w)).collect();
    let first = if n > SHOW { format!(", first {SHOW}") } else { String::new() };
    Err(format!(
        "{path}: JPEG has no alpha, but {n} px are not opaque in {r}{first}: {}; save as .png or .webp",
        coords.join(" ")
    ))
}

/// Encodes `img` in the format named by the extension of `path` and writes it atomically.
pub fn save(sandbox: &Sandbox, path: &str, img: &Image, quality: Option<u8>) -> Result<(), String> {
    let enc = encode_for_path(path, img, quality)?;
    sandbox.write_file_atomic(path, &enc.bytes)
}
