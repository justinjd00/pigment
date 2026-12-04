//! Checks: contracts between a baseline image and a result. `Err` holds the agent-facing
//! reason: counts, bounding box, first coordinates, offending colours, and a hint.

use crate::mask::bbox_of;
use crate::{Image, Mask, Rect, cheb, hex};

/// Coordinates shown in a failure.
const SHOW: usize = 8;

fn same_size(base: &Image, img: &Image) -> Result<(), String> {
    if (base.width(), base.height()) == (img.width(), img.height()) {
        return Ok(());
    }
    Err(format!(
        "image is {}x{} but the baseline is {}x{}; the sizes must match",
        img.width(),
        img.height(),
        base.width(),
        base.height()
    ))
}

fn pixels(img: &Image) -> &[[u8; 4]] {
    img.as_rgba8().as_chunks::<4>().0
}

fn rgb_key(p: [u8; 4]) -> u32 {
    u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])
}

fn key_rgb(k: u32) -> [u8; 3] {
    [(k >> 16) as u8, (k >> 8) as u8, k as u8]
}

fn bbox_text(r: Option<Rect>) -> String {
    r.map(|r| r.to_string()).unwrap_or_default()
}

/// Indices of pixels that differ between two same-size images.
fn changed(base: &Image, img: &Image) -> impl Iterator<Item = usize> {
    pixels(base).iter().zip(pixels(img)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i)
}

/// Number and bounding box of changed pixels (same-size images).
pub fn diff(base: &Image, img: &Image) -> (u64, Option<Rect>) {
    (changed(base, img).count() as u64, bbox_of(img.width(), changed(base, img)))
}

/// No pixel outside `mask` differs from `base` (full RGBA).
pub fn unchanged_outside(base: &Image, img: &Image, mask: &Mask) -> Result<(), String> {
    same_size(base, img)?;
    let w = img.width() as usize;
    let outside = || changed(base, img).filter(|&i| !mask.bits()[i]);
    let n = outside().count();
    if n == 0 {
        return Ok(());
    }
    let coords: Vec<String> = outside().take(SHOW).map(|i| format!("{},{}", i % w, i / w)).collect();
    let first = if n > SHOW { format!(", first {SHOW}") } else { String::new() };
    let mut msg = format!(
        "{n} px changed outside the mask in {}{first}: {}",
        bbox_text(bbox_of(img.width(), outside())),
        coords.join(" ")
    );
    // Changes hugging the mask are usually its anti-aliased edge.
    for k in 1..=3 {
        let grown = mask.grow(k);
        if outside().all(|i| grown.bits()[i]) {
            msg += &format!("\n  hint: all of them are within {k} px of the mask (anti-aliasing halo?); try grow({k})");
            break;
        }
    }
    Err(msg)
}

/// Offending colours as "#rrggbb xN<extra>", most frequent first, then by colour. Needs
/// 4 bytes per offending pixel (the sorted list) and a few bytes more.
fn colour_list(n: usize, keys: impl Iterator<Item = u32>, extra: impl Fn([u8; 3]) -> String) -> (usize, String) {
    let mut keys: Vec<u32> = {
        let mut v = Vec::with_capacity(n);
        v.extend(keys);
        v
    };
    keys.sort_unstable();
    let mut top: Vec<(u64, u32)> = Vec::with_capacity(SHOW + 1);
    let mut distinct = 0;
    for run in keys.chunk_by(|a, b| a == b) {
        distinct += 1;
        top.push((run.len() as u64, run[0]));
        top.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        top.truncate(SHOW);
    }
    let mut items: Vec<String> =
        top.iter().map(|&(n, k)| format!("{} x{n}{}", hex(key_rgb(k)), extra(key_rgb(k)))).collect();
    if distinct > SHOW {
        items.push("...".into());
    }
    (distinct, items.join(", "))
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("1 {word}") } else { format!("{n} {word}s") }
}

/// Every masked, visible (alpha > 0) pixel has a palette colour, within `tol` per RGB channel.
pub fn palette_in(img: &Image, mask: &Mask, palette: &[[u8; 4]], tol: u8) -> Result<(), String> {
    let px = pixels(img);
    let bad = || {
        (0..px.len()).filter(|&i| mask.bits()[i] && px[i][3] > 0 && !palette.iter().any(|c| cheb(&px[i], c, 3) <= tol))
    };
    let n = bad().count();
    if n == 0 {
        return Ok(());
    }
    let nearest = |rgb: [u8; 3]| {
        let p = [rgb[0], rgb[1], rgb[2], 255];
        let c = palette.iter().min_by_key(|c| cheb(&p, *c, 3)).expect("non-empty palette");
        format!(" (nearest {}, off {})", hex([c[0], c[1], c[2]]), cheb(&p, c, 3))
    };
    let (k, list) = colour_list(n, bad().map(|i| rgb_key(px[i])), nearest);
    Err(format!(
        "{} outside the palette on {n} px in {}: {list}",
        plural(k, "colour"),
        bbox_text(bbox_of(img.width(), bad()))
    ))
}

/// Every visible colour of `img` (RGB of pixels with alpha > 0) also appears in `base`.
pub fn no_new_colors(base: &Image, img: &Image) -> Result<(), String> {
    let mut known = vec![0u64; 1 << 18]; // one bit per RGB colour: 2 MiB
    for &p in pixels(base).iter().filter(|p| p[3] > 0) {
        let k = rgb_key(p) as usize;
        known[k >> 6] |= 1 << (k & 63);
    }
    let px = pixels(img);
    let new = || {
        (0..px.len()).filter(|&i| {
            let k = rgb_key(px[i]) as usize;
            px[i][3] > 0 && known[k >> 6] & (1 << (k & 63)) == 0
        })
    };
    let n = new().count();
    if n == 0 {
        return Ok(());
    }
    let (k, list) = colour_list(n, new().map(|i| rgb_key(px[i])), |_| String::new());
    Err(format!("{} on {n} px in {}: {list}", plural(k, "new colour"), bbox_text(bbox_of(img.width(), new()))))
}

/// At most `max` pixels differ from `base` (full RGBA).
pub fn changed_max(base: &Image, img: &Image, max: u64) -> Result<(), String> {
    same_size(base, img)?;
    let (n, bbox) = diff(base, img);
    if n <= max {
        return Ok(());
    }
    Err(format!("{n} px changed in {}; max is {max}", bbox_text(bbox)))
}

/// The image is exactly `w` x `h`.
pub fn size_eq(img: &Image, w: u32, h: u32) -> Result<(), String> {
    if (img.width(), img.height()) == (w, h) {
        return Ok(());
    }
    Err(format!("image is {}x{}, expected {w}x{h}", img.width(), img.height()))
}

/// At most `max` pixels differ from `reference` by more than `tol` in any channel (Chebyshev
/// RGBA distance). A pair where both pixels have alpha 0 counts as equal.
pub fn diff_vs(img: &Image, reference: &Image, tol: u8, max: u64) -> Result<(), String> {
    if (img.width(), img.height()) != (reference.width(), reference.height()) {
        return Err(format!(
            "image is {}x{} but the reference is {}x{}; the sizes must match",
            img.width(),
            img.height(),
            reference.width(),
            reference.height()
        ));
    }
    let (px, rf) = (pixels(img), pixels(reference));
    let dist = |i: usize| if px[i][3] == 0 && rf[i][3] == 0 { 0 } else { cheb(&px[i], &rf[i], 4) };
    let over = || (0..px.len()).filter(|&i| dist(i) > tol);
    let n = over().count() as u64;
    if n <= max {
        return Ok(());
    }
    let w = img.width() as usize;
    let coords: Vec<String> = over().take(SHOW).map(|i| format!("{},{}", i % w, i / w)).collect();
    let first = if n > SHOW as u64 { format!(", first {SHOW}") } else { String::new() };
    // The largest distance; the first pixel with it on ties.
    let (d, at) = over().map(|i| (dist(i), i)).fold((0, 0), |b, c| if c.0 > b.0 { c } else { b });
    Err(format!(
        "{n} px differ by more than {tol} in {}{first}: {}; largest {d} at {},{}; max is {max}",
        bbox_text(bbox_of(img.width(), over())),
        coords.join(" "),
        at % w,
        at / w
    ))
}
