//! Deterministic synthetic test images (integer math only).
//!
//! `tests/fixtures/*.png` are these images encoded as PNG; a test checks that
//! regenerating them reproduces the committed bytes.

use crate::Image;

/// All fixtures as `(file stem, image)`.
pub fn all() -> Vec<(&'static str, Image)> {
    vec![("lines", lines()), ("flats", flats()), ("gradient", gradient())]
}

/// Anti-aliased coverage (0..=256) for a pixel `dist_q8` (1/256 px) from a stroke centre,
/// for a stroke of half-width `half_q8`.
fn coverage(dist_q8: i64, half_q8: i64) -> i64 {
    (half_q8 + 128 - dist_q8).clamp(0, 256)
}

/// Blends `ink` over `base` with integer coverage 0..=256.
fn blend(base: [u8; 4], ink: [u8; 3], cov: i64) -> [u8; 4] {
    let mix = |b: u8, i: u8| ((i64::from(b) * (256 - cov) + i64::from(i) * cov + 128) >> 8) as u8;
    [mix(base[0], ink[0]), mix(base[1], ink[1]), mix(base[2], ink[2]), base[3]]
}

/// A simple face in line art: black head ring, dark-brown eyes and mouth, all anti-aliased,
/// on white. 96x96.
pub fn lines() -> Image {
    const S: u32 = 96;
    const BLACK: [u8; 3] = [0, 0, 0];
    const BROWN: [u8; 3] = [0x3a, 0x2a, 0x20];
    let mut img = Image::filled(S, S, [255, 255, 255, 255]);
    for y in 0..S {
        for x in 0..S {
            let mut px = img.pixel(x, y);
            // Head ring: radius 36, stroke half-width 1.5 px.
            let (dx, dy) = (i64::from(x) * 2 + 1 - 96, i64::from(y) * 2 + 1 - 96); // in half-pixels
            let d2 = dx * dx + dy * dy; // (2*dist)^2
            let r = 72; // 2 * 36
            let dist_q8 = (d2 - r * r).abs() * 256 / (4 * r); // |d^2-r^2| / (2r), in 1/256 px
            px = blend(px, BLACK, coverage(dist_q8, 384));
            // Eyes: filled discs of radius 4 at (36,40) and (60,40).
            for cx in [36i64, 60] {
                let (ex, ey) = (i64::from(x) * 2 + 1 - cx * 2, i64::from(y) * 2 + 1 - 80);
                let e2 = ex * ex + ey * ey;
                let inside_q8 = (64 - e2) * 256 / 32; // >0 inside radius 4 (8 half-px)
                px = blend(px, BROWN, (inside_q8 + 128).clamp(0, 256));
            }
            // Mouth: horizontal stroke y=62, x in 38..58, half-width 1 px.
            if (38..58).contains(&x) {
                let dist_q8 = (i64::from(y) * 256 + 128 - 62 * 256 - 128).abs();
                px = blend(px, BROWN, coverage(dist_q8, 256));
            }
            img.set_pixel(x, y, px);
        }
    }
    img
}

/// Four flat quadrants, a fully transparent centre square and a half-transparent top band. 64x64.
pub fn flats() -> Image {
    let mut img = Image::filled(64, 64, [0, 0, 0, 255]);
    for y in 0..64 {
        for x in 0..64 {
            let mut px = match (x < 32, y < 32) {
                (true, true) => [220, 40, 40, 255],
                (false, true) => [40, 180, 60, 255],
                (true, false) => [40, 70, 220, 255],
                (false, false) => [240, 210, 50, 255],
            };
            if y < 4 {
                px[3] = 128;
            }
            if (24..40).contains(&x) && (24..40).contains(&y) {
                px = [0, 0, 0, 0];
            }
            img.set_pixel(x, y, px);
        }
    }
    img
}

/// Smooth RGB gradient, opaque. 64x64.
pub fn gradient() -> Image {
    let mut img = Image::filled(64, 64, [0, 0, 0, 255]);
    for y in 0..64u32 {
        for x in 0..64u32 {
            img.set_pixel(x, y, [(x * 4) as u8, (y * 4) as u8, ((x + y) * 2) as u8, 255]);
        }
    }
    img
}

/// A small deterministic PRNG (xorshift64*) for tests and fuzzing: same seed, same sequence
/// on every platform.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A value in `0..n` (`n` > 0).
    pub fn below(&mut self, n: u32) -> u32 {
        (((self.next_u64() >> 32) * u64::from(n)) >> 32) as u32
    }
}
