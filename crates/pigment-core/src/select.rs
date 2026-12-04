//! Selectors: images to masks, by meaning (colour, alpha, region, line art).

use crate::mask::for_neighbours;
use crate::{Image, Mask, cheb};

fn by_pixel(img: &Image, f: impl Fn(&[u8]) -> bool) -> Mask {
    let bits = img.as_rgba8().as_chunks::<4>().0.iter().map(|p| f(p)).collect();
    Mask::from_bits(img.width(), img.height(), bits)
}

/// Pixels whose RGBA is within `tol` of `rgba` on every channel (Chebyshev, inclusive).
pub fn color(img: &Image, rgba: [u8; 4], tol: u8) -> Mask {
    by_pixel(img, |p| cheb(p, &rgba, 4) <= tol)
}

/// Pixels whose alpha is in `min..=max`.
pub fn alpha(img: &Image, min: u8, max: u8) -> Mask {
    by_pixel(img, |p| (min..=max).contains(&p[3]))
}

/// The region connected to (`x`, `y`) whose colours are within `tol` of the seed's colour
/// (Chebyshev over RGBA). 4- or 8-connected. The seed must lie inside the image.
pub fn flood(img: &Image, x: u32, y: u32, tol: u8, conn8: bool) -> Mask {
    let (w, h) = (img.width(), img.height());
    assert!(x < w && y < h, "flood seed outside the image");
    let px = img.as_rgba8().as_chunks::<4>().0;
    let seed = px[(y * w + x) as usize];
    let mut out = vec![false; px.len()];
    let start = y * w + x;
    out[start as usize] = true;
    // Marked when pushed, so the stack never holds more than one entry per pixel; allocated
    // once at that size so it never reallocates (callers budget 4 bytes per pixel).
    let mut stack = Vec::with_capacity(px.len());
    stack.push(start);
    while let Some(i) = stack.pop() {
        for_neighbours(i, w, h, conn8, |j| {
            if !out[j] && cheb(&px[j], &seed, 4) <= tol {
                out[j] = true;
                stack.push(j as u32);
            }
        });
    }
    Mask::from_bits(w, h, out)
}

/// Lightness 0..=255 of a pixel as seen over white paper: integer BT.601 luma of the colour,
/// blended with white by its alpha.
pub fn luma(p: [u8; 4]) -> u8 {
    let y = (77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2]) + 128) >> 8;
    (255 - ((255 - y) * u32::from(p[3]) + 127) / 255) as u8
}

/// Line art: pixels with `luma <= dark`, plus their anti-aliased edges: pixels with
/// `luma <= soft` that are 8-connected to such a dark pixel through other soft pixels.
pub fn lines(img: &Image, dark: u8, soft: u8) -> Mask {
    let (w, h) = (img.width(), img.height());
    let soft = soft.max(dark);
    let l: Vec<u8> = img.as_rgba8().as_chunks::<4>().0.iter().map(|p| luma(*p)).collect();
    let mut out: Vec<bool> = l.iter().map(|&v| v <= dark).collect();
    // Every pixel is pushed at most once, so this never reallocates.
    let mut stack: Vec<u32> = Vec::with_capacity(l.len());
    stack.extend((0..l.len() as u32).filter(|&i| out[i as usize]));
    while let Some(i) = stack.pop() {
        for_neighbours(i, w, h, true, |j| {
            if !out[j] && l[j] <= soft {
                out[j] = true;
                stack.push(j as u32);
            }
        });
    }
    Mask::from_bits(w, h, out)
}
