//! Pigment I/O: the filesystem sandbox and image codecs.
//!
//! Every path a script names goes through [`Sandbox`]; every decoded image is checked
//! against [`pigment_core::Limits`] before its pixel buffer is allocated.
#![forbid(unsafe_code)]

mod codec;
mod sandbox;

pub use codec::{decode_png, encode_png};
pub use sandbox::Sandbox;

use pigment_core::{Image, Limits};

/// Reads and decodes the image at `path` (sandboxed, size-limited).
pub fn load(sandbox: &Sandbox, path: &str, limits: &Limits) -> Result<Image, String> {
    let bytes = sandbox.read_file(path, limits.max_file_bytes)?;
    decode(&bytes, limits).map_err(|e| format!("{path}: {e}"))
}

/// Decodes image bytes, picking the codec from the file signature.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Image, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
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
