//! Pigment core: RGBA8 images, masks, selectors, edits, checks and limits.
//!
//! All per-pixel math is integer-only so output is byte-identical on every platform.
#![forbid(unsafe_code)]

pub mod check;
pub mod edit;
pub mod fixtures;
mod image;
pub mod kernel;
mod limits;
mod mask;
pub mod par;
pub mod select;

pub use image::{Image, Rect};
pub use limits::Limits;
pub use mask::Mask;

/// `#rrggbb` for the colour part of a pixel.
pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// The largest per-channel difference over the first `n` channels (Chebyshev distance).
pub fn cheb(a: &[u8], b: &[u8], n: usize) -> u8 {
    a[..n].iter().zip(&b[..n]).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0)
}
