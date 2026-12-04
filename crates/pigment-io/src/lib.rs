//! Pigment I/O: the filesystem sandbox and image codecs.
//!
//! Every path a script names goes through [`Sandbox`]; every decoded image is checked
//! against [`pigment_core::Limits`] before its pixel buffer is allocated.
#![forbid(unsafe_code)]

mod codec;
mod sandbox;

pub use codec::{decode_png, encode_png};
pub use sandbox::{Sandbox, StagedWrite, io_msg, normalize_path};

/// Raw codec entry points, exposed only for the determinism tests (`det_*`). Not a stable
/// API: `load` and `save` will reach these codecs through a checked layer.
#[doc(hidden)]
pub mod det {
    pub use crate::codec::{CappedVec, WEBP_MAX_SIDE, decode_jpeg_raw, decode_webp_raw, encode_jpeg, encode_webp};
}

use pigment_core::{Image, Limits};

const PNG_SIGNATURE: &[u8] = &[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

/// Reads and decodes the image at `path` (sandboxed, size-limited).
pub fn load(sandbox: &Sandbox, path: &str, limits: &Limits) -> Result<Image, String> {
    let bytes = sandbox.read_file(path, limits.max_file_bytes, "max_file_bytes")?;
    decode(&bytes, limits).map_err(|e| format!("{path}: {e}"))
}

/// Width and height from an image header, without decoding pixels. `None` if unknown.
pub fn peek_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(PNG_SIGNATURE) && bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        let be = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        return Some((be(16), be(20)));
    }
    None
}

/// Decodes image bytes, picking the codec from the file signature.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Image, String> {
    if bytes.starts_with(PNG_SIGNATURE) {
        decode_png(bytes, limits)
    } else {
        Err("unsupported format (supported: png)".into())
    }
}

/// Encodes `img` in the format named by the extension of `path` and writes it atomically.
pub fn save(sandbox: &Sandbox, path: &str, img: &Image) -> Result<(), String> {
    let bytes = encode_for_path(path, img)?;
    sandbox.write_file_atomic(path, &bytes)
}

/// Encodes `img` for the format named by `path`'s extension.
pub fn encode_for_path(path: &str, img: &Image) -> Result<Vec<u8>, String> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" => encode_png(img),
        _ => Err(format!("{path}: unsupported output extension '.{ext}' (supported: .png)")),
    }
}
