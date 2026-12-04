use pigment_core::{Image, Limits};
use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Transformations};
use std::io::{self, Cursor, Write};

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

/// An upper bound on the PNG file `encode_png` writes for a `w`x`h` RGBA8 image.
///
/// The zlib stream holds `raw = h (1 + 4w)` filtered bytes. Deflate expands incompressible
/// data by at most 1/8 even with 9-bit fixed-Huffman literals, plus block headers; random
/// noise measures about `raw` (stored blocks, 5 bytes per 65535). `raw / 4` is a margin
/// over both, chosen rather than proven. 4 KiB covers the signature, IHDR, IEND, the zlib
/// header and checksum, and the 12 framing bytes of each IDAT chunk.
fn png_bound(w: u32, h: u32) -> Result<usize, String> {
    let raw = u64::from(h) * (1 + 4 * u64::from(w));
    usize::try_from(raw + raw / 4 + 4096).map_err(|_| format!("png encode: {w}x{h} is too large"))
}

/// Encodes RGBA8 as PNG with fixed settings (zlib level 6, adaptive filter, no metadata
/// chunks), so the same pixels always give the same bytes. The file is written into a
/// [`CappedVec`] sized by [`png_bound`], so the output buffer never reallocates.
pub fn encode_png(img: &Image) -> Result<Vec<u8>, String> {
    let mut out = CappedVec::new(png_bound(img.width(), img.height())?);
    let mut enc = Encoder::new(&mut out, img.width(), img.height());
    enc.set_color(ColorType::Rgba);
    enc.set_depth(BitDepth::Eight);
    enc.set_compression(Compression::Balanced);
    let mut writer = enc.write_header().map_err(|e| format!("png encode: {e}"))?;
    writer.write_image_data(img.as_rgba8()).map_err(|e| format!("png encode: {e}"))?;
    writer.finish().map_err(|e| format!("png encode: {e}"))?;
    Ok(out.into_inner())
}

/// A byte buffer with a fixed maximum size, for encoder output.
///
/// The whole capacity is reserved up front, so the buffer never reallocates (no
/// doubling peak). A write that would pass the cap writes nothing and fails with an
/// [`io::ErrorKind::StorageFull`] error.
#[derive(Debug)]
pub struct CappedVec {
    buf: Vec<u8>,
    cap: usize,
}

impl CappedVec {
    /// An empty buffer that will hold at most `cap` bytes.
    pub fn new(cap: usize) -> CappedVec {
        CappedVec { buf: Vec::with_capacity(cap), cap }
    }

    /// The bytes written so far.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    /// The maximum number of bytes this buffer accepts.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// The allocated capacity of the inner buffer (at least `cap`, never grows).
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }
}

impl Write for CappedVec {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.cap - self.buf.len() {
            return Err(io::Error::new(io::ErrorKind::StorageFull, format!("output would exceed {} bytes", self.cap)));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `"{what}: {err}"` with the library's error text cut to 80 characters at a char boundary.
fn lib_err(what: &str, err: impl std::fmt::Display) -> String {
    let text = err.to_string();
    let cut = text.char_indices().nth(80).map_or(text.len(), |(i, _)| i);
    format!("{what}: {}", &text[..cut])
}

/// Decodes a JPEG to RGBA8 with zune-jpeg: scalar code only, strict mode (truncated files
/// fail), and frame dimensions bounded by `max_w` x `max_h` before any pixel buffer exists.
/// Returns width, height, the frame's component count, and the pixels.
pub fn decode_jpeg_raw(bytes: &[u8], max_w: u32, max_h: u32) -> Result<(u32, u32, u8, Vec<u8>), String> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let opts = DecoderOptions::default()
        .set_max_width(max_w as usize)
        .set_max_height(max_h as usize)
        .set_use_unsafe(false)
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().map_err(|e| lib_err("bad jpeg", e))?;
    let (w, h) = dec.dimensions().ok_or("bad jpeg: no frame header (SOF) found")?;
    let comps = dec.info().ok_or("bad jpeg: no frame header (SOF) found")?.components;
    match dec.input_colorspace() {
        Some(ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGB) => {}
        other => return Err(format!("unsupported jpeg: {other:?} colour")),
    }
    let (w, h) = (u32::try_from(w).map_err(|_| "bad jpeg: width")?, u32::try_from(h).map_err(|_| "bad jpeg: height")?);
    let n = (w as usize).checked_mul(h as usize).and_then(|p| p.checked_mul(4)).ok_or("bad jpeg: image too large")?;
    if dec.output_buffer_size() != Some(n) {
        return Err(format!("bad jpeg: output size differs from {w}x{h} RGBA"));
    }
    let mut px = vec![0; n];
    dec.decode_into(&mut px).map_err(|e| lib_err("bad jpeg", e))?;
    Ok((w, h, comps, px))
}

/// Decodes a still WebP (lossy or lossless) to RGBA8 with image-webp. Lossy chroma uses
/// bilinear ("fancy") upsampling. Returns width, height, whether the file has alpha, and
/// the pixels; without alpha, every pixel's alpha is 255.
pub fn decode_webp_raw(bytes: &[u8]) -> Result<(u32, u32, bool, Vec<u8>), String> {
    use image_webp::{UpsamplingMethod, WebPDecoder};

    let mut dec = WebPDecoder::new(Cursor::new(bytes)).map_err(|e| lib_err("bad webp", e))?;
    if dec.is_animated() {
        return Err("unsupported webp: animated; only still images are supported".into());
    }
    dec.set_lossy_upsampling(UpsamplingMethod::Bilinear);
    let (w, h) = dec.dimensions();
    let alpha = dec.has_alpha();
    let n = (w as usize).checked_mul(h as usize).ok_or("bad webp: image too large")?;
    let bpp = if alpha { 4 } else { 3 };
    if dec.output_buffer_size() != n.checked_mul(bpp) {
        return Err(format!("bad webp: output size differs from {w}x{h}"));
    }
    let mut px = vec![0; n.checked_mul(4).ok_or("bad webp: image too large")?];
    dec.read_image(&mut px[..n * bpp]).map_err(|e| lib_err("bad webp", e))?;
    if !alpha {
        // RGB was read into the front of the buffer; spread it to RGBA from the end, so
        // no pixel is overwritten before it has been moved.
        for i in (0..n).rev() {
            px.copy_within(i * 3..i * 3 + 3, i * 4);
            px[i * 4 + 3] = 255;
        }
    }
    Ok((w, h, alpha, px))
}

/// Encodes an opaque RGBA8 image as baseline JPEG: the given quality (1..=100), 4:4:4
/// (no chroma subsampling), the standard Huffman tables, no metadata. Alpha is ignored.
/// The output is written into a [`CappedVec`] of `cap` bytes; a larger file is an error.
pub fn encode_jpeg(img: &Image, quality: u8, cap: usize) -> Result<Vec<u8>, String> {
    use jpeg_encoder::{ColorType, Encoder, EncodingError, SamplingFactor};

    let (w, h) = (img.width(), img.height());
    let too_big = || format!("jpeg stores at most 65535 px per side; image is {w}x{h}");
    let (w16, h16) = (u16::try_from(w).map_err(|_| too_big())?, u16::try_from(h).map_err(|_| too_big())?);
    let mut out = CappedVec::new(cap);
    let mut enc = Encoder::new(&mut out, quality);
    // jpeg-encoder picks 4:2:0 below quality 90; Pigment always writes 4:4:4.
    enc.set_sampling_factor(SamplingFactor::F_1_1);
    match enc.encode(img.as_rgba8(), w16, h16, ColorType::Rgba) {
        Ok(()) => Ok(out.into_inner()),
        Err(EncodingError::IoError(e)) if e.kind() == io::ErrorKind::StorageFull => {
            Err(format!("encoded jpeg would exceed {cap} bytes"))
        }
        Err(e) => Err(lib_err("jpeg encode", e)),
    }
}

/// The largest side image-webp can encode (the VP8L header has 14-bit dimensions).
pub const WEBP_MAX_SIDE: u32 = 16384;

/// Encodes RGBA8 as lossless WebP (VP8L, image-webp's default parameters, no metadata).
/// Every pixel, including the colour of fully transparent ones, decodes back exactly.
pub fn encode_webp(img: &Image) -> Result<Vec<u8>, String> {
    use image_webp::{ColorType, WebPEncoder};

    let (w, h) = (img.width(), img.height());
    if w > WEBP_MAX_SIDE || h > WEBP_MAX_SIDE {
        return Err(format!("webp stores at most {WEBP_MAX_SIDE} px per side; image is {w}x{h}"));
    }
    let mut out = Vec::new();
    WebPEncoder::new(&mut out).encode(img.as_rgba8(), w, h, ColorType::Rgba8).map_err(|e| lib_err("webp encode", e))?;
    Ok(out)
}
