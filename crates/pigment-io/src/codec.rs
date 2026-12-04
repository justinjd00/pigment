use pigment_core::Image;
use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Transformations};
use std::io::{self, Cursor, Write};

/// Decodes a PNG whose IHDR says `w` x `h` to RGBA8. 16-bit samples are reduced to their
/// high byte, palettes and low bit depths are expanded. Text and ICC chunks are skipped
/// unread (no zTXt bombs). The pixels are read into one `4wh` buffer and grey, grey + alpha
/// and RGB are spread to RGBA in place, from the end.
pub(crate) fn decode_png(bytes: &[u8], w: u32, h: u32) -> Result<Vec<u8>, String> {
    let mut dec = Decoder::new(Cursor::new(bytes));
    dec.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    dec.set_ignore_text_chunk(true);
    dec.set_ignore_iccp_chunk(true);
    let info = dec.read_header_info().map_err(|e| lib_err("bad png", e))?;
    if (info.width, info.height) != (w, h) {
        return Err("bad png: header differs from the image data".into());
    }
    // Cap the decoder's own allocations to what this image needs.
    let n = w as usize * h as usize;
    dec.set_limits(png::Limits { bytes: n * 8 + (1 << 20) });
    let mut reader = dec.read_info().map_err(|e| lib_err("bad png", e))?;
    let mut px = vec![0; n * 4];
    let frame = reader.next_frame(&mut px).map_err(|e| lib_err("bad png", e))?;
    let channels = match (frame.color_type, frame.bit_depth) {
        (ColorType::Rgba, BitDepth::Eight) => 4,
        (ColorType::Rgb, BitDepth::Eight) => 3,
        (ColorType::GrayscaleAlpha, BitDepth::Eight) => 2,
        (ColorType::Grayscale, BitDepth::Eight) => 1,
        _ => return Err("bad png: decoder did not expand to 8-bit samples".into()),
    };
    if (frame.width, frame.height) != (w, h) || frame.buffer_size() != n * channels {
        return Err(format!("bad png: first frame is not {w}x{h}"));
    }
    // Going from the last pixel down, no pixel is overwritten before it has been moved.
    match channels {
        3 => {
            for i in (0..n).rev() {
                px.copy_within(3 * i..3 * i + 3, 4 * i);
                px[4 * i + 3] = 255;
            }
        }
        2 => {
            for i in (0..n).rev() {
                let (g, a) = (px[2 * i], px[2 * i + 1]);
                px[4 * i..4 * i + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        1 => {
            for i in (0..n).rev() {
                let g = px[i];
                px[4 * i..4 * i + 4].copy_from_slice(&[g, g, g, 255]);
            }
        }
        _ => {}
    }
    Ok(px)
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

    /// The bytes written, in a buffer no larger than they are: the budget counts the length,
    /// so the reserved capacity must not stay allocated. Shrinking briefly holds the old and the
    /// new buffer; the caller's encode scratch covers that.
    pub fn into_inner(mut self) -> Vec<u8> {
        self.buf.shrink_to_fit();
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

/// `"{what}: {err}"` with the library's error text on one line (runs of whitespace and
/// control characters become one space) and cut to 80 characters at a char boundary.
fn lib_err(what: &str, err: impl std::fmt::Display) -> String {
    let text = err.to_string();
    let text = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty());
    let text = text.collect::<Vec<_>>().join(" ");
    let cut = text.char_indices().nth(80).map_or(text.len(), |(i, _)| i);
    format!("{what}: {}", &text[..cut])
}

/// zune's error text: its `Display` is its `Debug`, which quotes and escapes plain messages,
/// so those are taken as they are.
fn zune_err(e: zune_jpeg::errors::DecodeErrors) -> String {
    use zune_jpeg::errors::DecodeErrors;
    match e {
        DecodeErrors::Format(s) => lib_err("bad jpeg", s),
        DecodeErrors::FormatStatic(s) => lib_err("bad jpeg", s),
        e => lib_err("bad jpeg", e),
    }
}

/// Decodes a JPEG to RGBA8 with zune-jpeg: scalar code only, strict mode (truncated files
/// fail), and frame dimensions bounded by `max_w` x `max_h` before any pixel buffer exists.
/// Returns width, height, the frame's component count, and the pixels.
pub fn decode_jpeg_raw(bytes: &[u8], max_w: u32, max_h: u32) -> Result<(u32, u32, u8, Vec<u8>), String> {
    decode_jpeg(bytes, max_w, max_h, None)
}

/// [`decode_jpeg_raw`], and with `expect = Some(nf)` the frame must be exactly `max_w` x
/// `max_h` with `nf` components (checked before the pixel buffer is allocated).
pub(crate) fn decode_jpeg(
    bytes: &[u8],
    max_w: u32,
    max_h: u32,
    expect: Option<u8>,
) -> Result<(u32, u32, u8, Vec<u8>), String> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::errors::DecodeErrors;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let differs = || "bad jpeg: frame header differs from the first SOF".to_string();
    let opts = DecoderOptions::default()
        .set_max_width(max_w as usize)
        .set_max_height(max_h as usize)
        .set_use_unsafe(false)
        .set_strict_mode(true)
        .jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().map_err(|e| match e {
        // zune found a frame larger than the bound: not the frame the header walk found.
        DecodeErrors::Format(s) if s.starts_with("Image width ") || s.starts_with("Image height ") => differs(),
        e => zune_err(e),
    })?;
    let (w, h) = dec.dimensions().ok_or("bad jpeg: no frame header (SOF) found")?;
    let comps = dec.info().ok_or("bad jpeg: no frame header (SOF) found")?.components;
    let (w, h) = (u32::try_from(w).map_err(|_| differs())?, u32::try_from(h).map_err(|_| differs())?);
    if expect.is_some_and(|nf| (w, h, comps) != (max_w, max_h, nf)) {
        return Err(differs());
    }
    // The header walk refuses these first; this holds zune to it.
    let coded = |what: &str| format!("unsupported jpeg: {what}-coded; convert it to standard RGB JPEG first");
    match dec.input_colorspace() {
        Some(ColorSpace::YCbCr | ColorSpace::Luma) => {}
        Some(ColorSpace::RGB) => return Err(coded("RGB")),
        Some(ColorSpace::CMYK) if comps == 3 => return Err(coded("RGB")),
        Some(ColorSpace::CMYK) => return Err(coded("CMYK")),
        Some(ColorSpace::YCCK) => return Err(coded("YCCK")),
        _ => return Err("unsupported jpeg: unknown colour space".into()),
    }
    let n = (w as usize).checked_mul(h as usize).and_then(|p| p.checked_mul(4)).ok_or("bad jpeg: image too large")?;
    if dec.output_buffer_size() != Some(n) {
        return Err(format!("bad jpeg: output size differs from {w}x{h} RGBA"));
    }
    let mut px = vec![0; n];
    dec.decode_into(&mut px).map_err(zune_err)?;
    // Every pixel zune writes is opaque. At a setup marker (DQT, DHT, ...) inside the scan
    // data followed by EOI it stops and returns Ok, leaving the rest of the (zeroed) buffer
    // unwritten. Known limit: at an EOI inside the scan data it decodes the missing MCUs from
    // zero bits and writes every pixel, so a file cut there and closed with EOI loads with
    // wrong pixels below the cut, and nothing in zune's API shows it.
    if px.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
        return Err("bad jpeg: image data ends before the last pixel".into());
    }
    Ok((w, h, comps, px))
}

/// Decodes a still WebP (lossy or lossless) to RGBA8 with image-webp. Lossy chroma uses
/// bilinear ("fancy") upsampling. Returns width, height, whether the file has alpha, and
/// the pixels; without alpha, every pixel's alpha is 255.
pub fn decode_webp_raw(bytes: &[u8]) -> Result<(u32, u32, bool, Vec<u8>), String> {
    decode_webp(bytes, None)
}

/// [`decode_webp_raw`], and with `expect = Some((w, h, alpha))` the decoder must report
/// exactly that, and a still image, before any pixel buffer is allocated.
pub(crate) fn decode_webp(bytes: &[u8], expect: Option<(u32, u32, bool)>) -> Result<(u32, u32, bool, Vec<u8>), String> {
    use image_webp::{UpsamplingMethod, WebPDecoder};

    let mut dec = WebPDecoder::new(Cursor::new(bytes)).map_err(|e| lib_err("bad webp", e))?;
    let (w, h) = dec.dimensions();
    let alpha = dec.has_alpha();
    if expect.is_some_and(|e| e != (w, h, alpha) || dec.is_animated()) {
        return Err("bad webp: header differs from the image data".into());
    }
    if dec.is_animated() {
        return Err("unsupported webp: animated; only still images are supported".into());
    }
    dec.set_lossy_upsampling(UpsamplingMethod::Bilinear);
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
    // The budget counts the length; the doubling capacity must not stay allocated.
    out.shrink_to_fit();
    Ok(out)
}
