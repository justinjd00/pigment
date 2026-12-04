//! Pigment core: RGBA8 images, limits, and pixel ops.
//!
//! All per-pixel math is integer-only so output is byte-identical on every platform.
#![forbid(unsafe_code)]

pub mod fixtures;
mod image;
mod limits;

pub use image::{Image, Rect};
pub use limits::Limits;
