//! Edits: masked pixel changes.

use crate::{Image, Mask, par};

fn map_masked(img: &Image, mask: &Mask, f: impl Fn([u8; 4]) -> [u8; 4]) -> Image {
    assert_eq!((img.width(), img.height()), (mask.width(), mask.height()), "mask size differs");
    let mut data = img.as_rgba8().to_vec();
    for (p, &on) in data.as_chunks_mut::<4>().0.iter_mut().zip(mask.bits()) {
        if on {
            *p = f(*p);
        }
    }
    Image::from_rgba8(img.width(), img.height(), data).expect("same size")
}

/// Sets the colour of every masked, visible (alpha > 0) pixel to `rgb`, keeping each pixel's
/// alpha. Transparent pixels keep their bytes.
pub fn recolor(img: &Image, mask: &Mask, rgb: [u8; 3]) -> Image {
    map_masked(img, mask, |p| if p[3] == 0 { p } else { [rgb[0], rgb[1], rgb[2], p[3]] })
}

/// Replaces the colour of every masked, visible (alpha > 0) pixel with the nearest palette
/// colour by squared RGB distance (the first one wins ties), keeping each pixel's alpha.
/// Runs on up to `threads` threads; the result does not depend on the count.
pub fn palette_map(img: &Image, palette: &[[u8; 4]], mask: &Mask, threads: usize) -> Image {
    assert!(!palette.is_empty(), "empty palette");
    assert_eq!((img.width(), img.height()), (mask.width(), mask.height()), "mask size differs");
    let w = img.width() as usize;
    let mut data = img.as_rgba8().to_vec();
    par::rows(&mut data, img.width(), 4, threads, |band, out| {
        let bits = &mask.bits()[band.y as usize * w..];
        for (p, &on) in out.as_chunks_mut::<4>().0.iter_mut().zip(bits) {
            if !on || p[3] == 0 {
                continue;
            }
            let d = |c: &[u8; 4]| (0..3).map(|i| (i32::from(p[i]) - i32::from(c[i])).pow(2)).sum::<i32>();
            let best = palette.iter().min_by_key(|c| d(c)).expect("non-empty");
            *p = [best[0], best[1], best[2], p[3]];
        }
    });
    Image::from_rgba8(img.width(), img.height(), data).expect("same size")
}

/// Maps the colour channels of every masked, visible (alpha > 0) pixel through `lut`
/// (from `levels_lut` or `curves_lut`), keeping alpha. Runs on up to `threads` threads; the
/// result does not depend on the count.
pub fn apply_lut(img: &Image, lut: &[u8; 256], mask: &Mask, threads: usize) -> Image {
    assert_eq!((img.width(), img.height()), (mask.width(), mask.height()), "mask size differs");
    let w = img.width() as usize;
    let mut data = img.as_rgba8().to_vec();
    par::rows(&mut data, img.width(), 4, threads, |band, out| {
        let bits = &mask.bits()[band.y as usize * w..];
        for (p, &on) in out.as_chunks_mut::<4>().0.iter_mut().zip(bits) {
            if on && p[3] > 0 {
                *p = [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize], p[3]];
            }
        }
    });
    Image::from_rgba8(img.width(), img.height(), data).expect("same size")
}

/// Porter-Duff "over" of straight RGBA8 `top` onto `base` at `opacity` percent, in integers.
///
/// With `S = a_top·opacity` (source alpha × 25500), `D = 25500` and `Dd = a_base·100`, the
/// result alpha × `D²` is `Ao = S·D + Dd·(D − S)`; then `a = round(255·Ao / D²)` and
/// `c = round((c_top·S·D + c_base·Dd·(D − S)) / Ao)`, half up, exact in u64. A pixel with
/// `S == 0` or `a == 0` keeps the base bytes.
fn over(base: [u8; 4], top: [u8; 4], opacity: u64) -> [u8; 4] {
    const D: u64 = 25_500;
    let s = u64::from(top[3]) * opacity;
    let dd = u64::from(base[3]) * 100;
    let ao = s * D + dd * (D - s); // <= D² = 650_250_000
    let a = (510 * ao + D * D) / (2 * D * D);
    if s == 0 || a == 0 {
        return base;
    }
    let c = |i: usize| ((2 * (u64::from(top[i]) * s * D + u64::from(base[i]) * dd * (D - s)) + ao) / (2 * ao)) as u8;
    [c(0), c(1), c(2), a as u8]
}

/// Draws `top` over `base` with its top-left corner at `x`, `y` (may be negative; the part
/// outside `base` is clipped) at `opacity` percent (0..=100). Only masked base pixels change;
/// the result has the base's size. Fails if `top` does not overlap `base` at all.
pub fn composite(base: &Image, top: &Image, x: i64, y: i64, opacity: u32, mask: &Mask) -> Result<Image, String> {
    assert_eq!((base.width(), base.height()), (mask.width(), mask.height()), "mask size differs");
    assert!(opacity <= 100, "opacity is a percentage");
    let (bw, bh) = (i64::from(base.width()), i64::from(base.height()));
    let (x0, x1) = (x.max(0), x.saturating_add(i64::from(top.width())).min(bw));
    let (y0, y1) = (y.max(0), y.saturating_add(i64::from(top.height())).min(bh));
    if x0 >= x1 || y0 >= y1 {
        return Err(format!("top ({}x{} at {x},{y}) does not overlap the {bw}x{bh} image", top.width(), top.height()));
    }
    let mut out = base.clone();
    for by in y0..y1 {
        for bx in x0..x1 {
            let (bx, by) = (bx as u32, by as u32);
            if mask.bits()[(by as usize) * (bw as usize) + bx as usize] {
                let t = top.pixel((i64::from(bx) - x) as u32, (i64::from(by) - y) as u32);
                out.set_pixel(bx, by, over(base.pixel(bx, by), t, u64::from(opacity)));
            }
        }
    }
    Ok(out)
}
