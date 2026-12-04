use pigment_core::{Image, Limits};
use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Transformations};
use std::io::Cursor;

/// Decodes a PNG to RGBA8. 16-bit samples are reduced to their high byte, palettes and
/// low bit depths are expanded. Text and ICC chunks are skipped unread (no zTXt bombs).
pub fn decode_png(bytes: &[u8], limits: &Limits) -> Result<Image, String> {
    let mut dec = Decoder::new(Cursor::new(bytes));
    dec.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    dec.set_ignore_text_chunk(true);
    dec.set_ignore_iccp_chunk(true);
    let (w, h) = {
        let info = dec.read_header_info().map_err(|e| format!("bad png: {e}"))?;
        (info.width, info.height)
    };
    limits.check_dims(w, h)?;
    // Header is within limits; cap the decoder's own allocations to what this image needs.
    let need = (w as usize) * (h as usize) * 8 + (1 << 20);
    dec.set_limits(png::Limits { bytes: need });
    let mut reader = dec.read_info().map_err(|e| format!("bad png: {e}"))?;
    let size = reader.output_buffer_size().ok_or("bad png: output too large")?;
    let mut buf = vec![0; size];
    let frame = reader.next_frame(&mut buf).map_err(|e| format!("bad png: {e}"))?;
    buf.truncate(frame.buffer_size());
    let px = w as usize * h as usize;
    let rgba = match frame.color_type {
        ColorType::Rgba => buf,
        ColorType::Rgb => buf.as_chunks::<3>().0.iter().flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().flat_map(|c| [c[0], c[0], c[0], c[1]]).collect(),
        ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        ColorType::Indexed => return Err("bad png: palette was not expanded".into()),
    };
    if rgba.len() != px * 4 {
        return Err(format!("bad png: decoded {} bytes for {w}x{h}", rgba.len()));
    }
    Image::from_rgba8(w, h, rgba)
}

/// Encodes RGBA8 as PNG with fixed settings (zlib level 6, adaptive filter, no metadata
/// chunks), so the same pixels always give the same bytes.
pub fn encode_png(img: &Image) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut enc = Encoder::new(&mut out, img.width(), img.height());
    enc.set_color(ColorType::Rgba);
    enc.set_depth(BitDepth::Eight);
    enc.set_compression(Compression::Balanced);
    let mut writer = enc.write_header().map_err(|e| format!("png encode: {e}"))?;
    writer.write_image_data(img.as_rgba8()).map_err(|e| format!("png encode: {e}"))?;
    writer.finish().map_err(|e| format!("png encode: {e}"))?;
    Ok(out)
}
