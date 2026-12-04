//! Image kernels (resize, blur, sharpen) on one separable integer engine.
//!
//! - Samples are premultiplied u16: `c·a` and `a·255`, both in `0..=65025`, exact.
//! - Weights come from [`tables`]: i32, each output position summing to exactly `2^K`;
//!   edges are folded onto the edge sample.
//! - Accumulators are i64. Each pass rounds half up and clamps to `0..=65025`.
//! - The first pass premultiplies source rows as it reads them and the last pass writes
//!   RGBA8 directly, so there is never a full premultiplied copy of the image.
//! - Passes run in row bands on up to `threads` threads ([`par`]); a vertical pass works in
//!   column tiles of `TILE_W` px. Neither changes the result.
//!
//! Every kernel allocates only what its [`Work`] lists, which the caller reserves first;
//! debug builds assert it.

pub mod tables;

use crate::Image;
use crate::par::{self, Band, THREAD_CAP, TILE_W};
use tables::{K, Taps, resize_taps, taps_bound};

/// Largest premultiplied sample.
const PMAX: i64 = 255 * 255;

/// Bytes of a kernel's allocations, computed from the sizes alone before it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    /// The RGBA8 result.
    pub out: u64,
    /// The premultiplied u16 image between the two passes.
    pub inter: u64,
    /// The coefficient tables.
    pub tables: u64,
    /// Per-thread rows and tiles, for `THREAD_CAP` threads whatever the thread count.
    pub scratch: u64,
}

impl Work {
    /// Everything, plus 2 MiB for small vectors (band lists, table building).
    pub fn bytes(&self) -> u64 {
        self.out + self.inter + self.tables + self.scratch + (2 << 20)
    }
}

/// Scratch for rows up to `w` px wide: one premultiplied row (8 B/px) and one tile of
/// accumulators (`TILE_W · 4` i64) per thread.
fn scratch(w: u32) -> u64 {
    THREAD_CAP as u64 * (8 * u64::from(w) + 32 * TILE_W as u64)
}

/// Straight RGBA8 to premultiplied `(c·a, a·255)`; exact.
pub fn premultiply(p: [u8; 4]) -> [u16; 4] {
    let a = u16::from(p[3]);
    [u16::from(p[0]) * a, u16::from(p[1]) * a, u16::from(p[2]) * a, a * 255]
}

/// Premultiplied back to straight RGBA8, rounding half up: `a8 = (2A + 255) / 510`; if that
/// is 0 the pixel is `(0,0,0,0)`, otherwise `c = (510·min(C, A) + A) / (2A)`.
/// `unpremultiply(premultiply(p)) == p` for every `p` with alpha > 0.
pub fn unpremultiply(p: [u16; 4]) -> [u8; 4] {
    let a = u32::from(p[3]);
    let a8 = (2 * a + 255) / 510;
    if a8 == 0 {
        return [0; 4];
    }
    let c = |v: u16| ((510 * u32::from(v).min(a) + a) / (2 * a)) as u8;
    [c(p[0]), c(p[1]), c(p[2]), a8 as u8]
}

/// An accumulator back to a sample: `/ 2^K`, half up, clamped.
fn finish(acc: i64) -> u16 {
    ((acc + (1 << (K - 1))) >> K).clamp(0, PMAX) as u16
}

/// Where a pass reads: straight RGBA8 (premultiplied as it is read) or premultiplied u16.
#[derive(Clone, Copy)]
enum Src<'a> {
    Rgba8(&'a [u8]),
    Pre(&'a [u16]),
}

impl Src<'_> {
    /// Pixel `i` (counted in pixels), premultiplied.
    fn px(self, i: usize) -> [u16; 4] {
        match self {
            Src::Rgba8(d) => premultiply([d[4 * i], d[4 * i + 1], d[4 * i + 2], d[4 * i + 3]]),
            Src::Pre(d) => [d[4 * i], d[4 * i + 1], d[4 * i + 2], d[4 * i + 3]],
        }
    }
}

/// Filters the rows of `band` along x: source rows are `sw` px wide, output position `x`
/// uses `t`'s taps. `put(x, y, sample, out_px)` stores each result. Returns the bytes of
/// scratch it allocated.
fn h_band<T>(
    src: Src,
    sw: usize,
    t: &Taps,
    band: Band,
    out: &mut [T],
    put: &impl Fn(usize, usize, [u16; 4], &mut [T]),
) -> u64 {
    let ow = t.start.len();
    let mut row: Vec<u16> = match src {
        Src::Rgba8(_) => Vec::with_capacity(4 * sw),
        Src::Pre(_) => Vec::new(),
    };
    for (r, orow) in out.chunks_exact_mut(4 * ow).enumerate() {
        let y = band.y as usize + r;
        let line: &[u16] = match src {
            Src::Rgba8(d) => {
                row.clear();
                row.extend(d[4 * y * sw..4 * (y + 1) * sw].as_chunks::<4>().0.iter().flat_map(|&p| premultiply(p)));
                &row
            }
            Src::Pre(d) => &d[4 * y * sw..4 * (y + 1) * sw],
        };
        let line = line.as_chunks::<4>().0;
        for (x, px) in orow.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let s = t.start[x] as usize;
            let mut acc = [0i64; 4];
            for (&w, p) in t.weights(x).iter().zip(&line[s..]) {
                for c in 0..4 {
                    acc[c] += i64::from(w) * i64::from(p[c]);
                }
            }
            put(x, y, acc.map(finish), px);
        }
    }
    row.capacity() as u64 * 2
}

/// Filters along y: output rows `band` (`w` px wide) from rows of `src` with `t`'s taps, in
/// column tiles of `TILE_W` px. `put` as for [`h_band`].
fn v_band<T>(
    src: Src,
    w: usize,
    t: &Taps,
    band: Band,
    out: &mut [T],
    put: &impl Fn(usize, usize, [u16; 4], &mut [T]),
) -> u64 {
    let mut acc: Vec<i64> = Vec::with_capacity(4 * TILE_W.min(w));
    for (r, orow) in out.chunks_exact_mut(4 * w).enumerate() {
        let y = band.y as usize + r;
        let s = t.start[y] as usize;
        for x0 in (0..w).step_by(TILE_W) {
            let tw = TILE_W.min(w - x0);
            acc.clear();
            acc.resize(4 * tw, 0);
            for (j, &wt) in t.weights(y).iter().enumerate() {
                let first = (s + j) * w + x0;
                for (i, a) in acc.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let p = src.px(first + i);
                    for c in 0..4 {
                        a[c] += i64::from(wt) * i64::from(p[c]);
                    }
                }
            }
            for (i, a) in acc.as_chunks::<4>().0.iter().enumerate() {
                let x = x0 + i;
                put(x, y, a.map(finish), &mut orow[4 * x..4 * x + 4]);
            }
        }
    }
    acc.capacity() as u64 * 8
}

fn taps_bytes(t: &Taps) -> u64 {
    4 * (t.start.capacity() + t.len.capacity() + t.off.capacity() + t.w.capacity()) as u64
}

/// Debug builds: the buffers a kernel allocated (`fixed`, plus the largest per-band
/// scratch for each of `THREAD_CAP` threads) fit what its `Work` reserved.
fn check_work(work: &Work, fixed: u64, scratch: &[u64]) {
    let per_thread = scratch.iter().copied().max().unwrap_or(0);
    debug_assert!(
        fixed + THREAD_CAP as u64 * per_thread <= work.bytes(),
        "kernel allocated {fixed} + {THREAD_CAP} x {per_thread} bytes; its Work reserves {}",
        work.bytes()
    );
}

/// Stores a sample in an intermediate image.
fn to_pre(_: usize, _: usize, p: [u16; 4], o: &mut [u16]) {
    o.copy_from_slice(&p);
}

/// Stores a sample as straight RGBA8.
fn to_rgba8(_: usize, _: usize, p: [u16; 4], o: &mut [u8]) {
    o.copy_from_slice(&unpremultiply(p));
}

/// Whether resize runs the horizontal pass first: the order with the smaller intermediate
/// (horizontal on ties).
fn horizontal_first(sw: u32, sh: u32, dw: u32, dh: u32) -> bool {
    u64::from(dw) * u64::from(sh) <= u64::from(sw) * u64::from(dh)
}

/// What [`resize`] allocates from `sw`x`sh` to `dw`x`dh`. An axis that keeps its size has
/// no table and no pass; with one pass there is no intermediate image.
pub fn resize_work(sw: u32, sh: u32, dw: u32, dh: u32) -> Work {
    let (x, y) = (sw != dw, sh != dh);
    let inter = if x && y { 8 * (u64::from(dw) * u64::from(sh)).min(u64::from(sw) * u64::from(dh)) } else { 0 };
    let tables = if x { taps_bound(sw, dw) } else { 0 } + if y { taps_bound(sh, dh) } else { 0 };
    Work { out: 4 * u64::from(dw) * u64::from(dh), inter, tables, scratch: scratch(sw.max(dw)) }
}

/// Lanczos3 resize to `dw`x`dh` (both >= 1), in sRGB, on premultiplied samples. An axis
/// that keeps its size is not filtered; the same size returns a copy. The caller reserves
/// `work` (from [`resize_work`]) first.
pub fn resize(img: &Image, dw: u32, dh: u32, threads: usize, work: &Work) -> Image {
    let (sw, sh) = (img.width(), img.height());
    if (sw, sh) == (dw, dh) {
        return img.clone();
    }
    let tx = (sw != dw).then(|| resize_taps(sw, dw));
    let ty = (sh != dh).then(|| resize_taps(sh, dh));
    let src = Src::Rgba8(img.as_rgba8());
    let (swu, dwu) = (sw as usize, dw as usize);
    let mut out = vec![0u8; 4 * dwu * dh as usize];
    let mut inter: Vec<u16> = Vec::new();
    let scratch = match (&tx, &ty) {
        (Some(tx), None) => par::rows(&mut out, dw, 4, threads, |b, o| h_band(src, swu, tx, b, o, &to_rgba8)),
        (None, Some(ty)) => par::rows(&mut out, dw, 4, threads, |b, o| v_band(src, swu, ty, b, o, &to_rgba8)),
        (Some(tx), Some(ty)) if horizontal_first(sw, sh, dw, dh) => {
            inter = vec![0; 4 * dwu * sh as usize];
            let mut s = par::rows(&mut inter, dw, 4, threads, |b, o| h_band(src, swu, tx, b, o, &to_pre));
            let pre = Src::Pre(&inter);
            s.extend(par::rows(&mut out, dw, 4, threads, |b, o| v_band(pre, dwu, ty, b, o, &to_rgba8)));
            s
        }
        (Some(tx), Some(ty)) => {
            inter = vec![0; 4 * swu * dh as usize];
            let mut s = par::rows(&mut inter, sw, 4, threads, |b, o| v_band(src, swu, ty, b, o, &to_pre));
            let pre = Src::Pre(&inter);
            s.extend(par::rows(&mut out, dw, 4, threads, |b, o| h_band(pre, swu, tx, b, o, &to_rgba8)));
            s
        }
        (None, None) => unreachable!("same size returned above"),
    };
    let tables = tx.as_ref().map_or(0, taps_bytes) + ty.as_ref().map_or(0, taps_bytes);
    check_work(work, out.capacity() as u64 + 2 * inter.capacity() as u64 + tables, &scratch);
    Image::from_rgba8(dw, dh, out).expect("dw x dh RGBA8")
}
