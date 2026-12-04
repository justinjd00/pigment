//! Image headers: format, size and the decoder's worst-case scratch, read from the first
//! bytes without decoding pixels. Every loop is bounded by the input length and nothing is
//! allocated, so a header can be checked against the limits before any decoder exists.

/// An image file format Pigment reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Webp,
}

/// What `peek_header` read: the decoder is later held to exactly these values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub format: Format,
    pub width: u32,
    pub height: u32,
    /// Samples per pixel in the file: 1 grey, 2 grey + alpha, 3 colour, 4 colour + alpha.
    pub channels: u8,
    /// Whether decoded pixels may have alpha below 255.
    pub alpha: bool,
    /// Upper bound on what the decoder allocates besides the RGBA8 output.
    pub scratch_bytes: u64,
    /// The part of `scratch_bytes` reserved for WebP lossless (VP8L) Huffman tables: 300 bytes
    /// per byte of VP8L or ALPH data. 0 for other images.
    pub tables_bytes: u64,
}

const MIB: u64 = 1 << 20;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Reads the format (from the file signature), size, channels and decoder scratch.
pub fn peek_header(bytes: &[u8]) -> Result<Header, String> {
    if bytes.starts_with(PNG_SIGNATURE) {
        png(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.len() < 12 {
        Err("bad webp: truncated header".into())
    } else if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        webp(bytes)
    } else {
        Err("unsupported format (supported: png, jpeg, webp)".into())
    }
}

fn be16(b: &[u8], i: usize) -> u32 {
    u32::from(u16::from_be_bytes([b[i], b[i + 1]]))
}

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

fn le24(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], 0])
}

/// PNG: size from IHDR, channels from the colour type plus a tRNS chunk before the image data.
/// The decoder works row by row: its scratch is a fixed 1 MiB plus 16 rows of the widest row
/// it handles (8 bytes per pixel: 16-bit RGBA; measured about 12), plus 3 bytes per byte of
/// eXIf, which png buffers whole (capacity doubling) and then clones.
fn png(b: &[u8]) -> Result<Header, String> {
    // Signature, then IHDR: length, type, 13 bytes of data, CRC.
    if b.len() < 33 || &b[12..16] != b"IHDR" {
        return Err("bad png: truncated header".into());
    }
    let color = b[25];
    let base = match color {
        0 => 1,
        2 | 3 => 3,
        4 => 2,
        6 => 4,
        _ => return Err(format!("bad png: unknown colour type {color}")),
    };
    let (trns, exif) = png_chunks(b);
    let channels = if matches!(color, 0 | 2 | 3) && trns { base + 1 } else { base };
    let width = be32(b, 16);
    Ok(Header {
        format: Format::Png,
        width,
        height: be32(b, 20),
        channels,
        alpha: channels % 2 == 0,
        scratch_bytes: MIB + 16 * (8 * u64::from(width) + 1) + 3 * exif,
        tables_bytes: 0,
    })
}

/// Before the first IDAT: whether there is a tRNS chunk, and the bytes of eXIf chunks.
fn png_chunks(b: &[u8]) -> (bool, u64) {
    let (mut trns, mut exif) = (false, 0);
    let mut i = 8usize;
    while i + 8 <= b.len() {
        let len = be32(b, i);
        match &b[i + 4..i + 8] {
            b"tRNS" => trns = true,
            // Clamped to the bytes present: png cannot buffer more than the file holds.
            b"eXIf" => exif += u64::from(len).min((b.len() - (i + 8)) as u64),
            b"IDAT" | b"IEND" => break,
            _ => {}
        }
        match i.checked_add(12).and_then(|j| j.checked_add(len as usize)) {
            Some(next) => i = next,
            None => break,
        }
    }
    (trns, exif)
}

/// Extended XMP segments a JPEG may have. zune re-sorts all of them after every header
/// marker (quadratic time); real files have a few, each up to 64 KB.
const MAX_EXT_XMP: u32 = 64;
const EXT_XMP: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";

/// What zune copies out of a JPEG's metadata segments, and the Adobe colour transform.
#[derive(Default)]
struct JpegMeta {
    ext_xmp: u32,
    /// APP1 (EXIF, XMP), APP2 (ICC, MPF, gain map) and APP13 (IPTC): zune copies each one.
    segments: u64,
    bytes: u64,
    /// The Adobe APP14 transform; once one other than 1 (YCbCr) is seen, it stays.
    adobe: Option<u8>,
}

impl JpegMeta {
    fn add(&mut self, m: u8, seg: &[u8]) -> Result<(), String> {
        if matches!(m, 0xe1 | 0xe2 | 0xed) {
            self.segments += 1;
            self.bytes += seg.len() as u64;
        }
        if m == 0xe1 && seg.starts_with(EXT_XMP) {
            self.ext_xmp += 1;
            if self.ext_xmp > MAX_EXT_XMP {
                return Err(format!(
                    "unsupported jpeg: more than {MAX_EXT_XMP} extended XMP segments; remove the XMP metadata first"
                ));
            }
        }
        if m == 0xee && seg.len() >= 12 && seg.starts_with(b"Adobe") {
            self.adobe = self.adobe.filter(|&t| t != 1).or(Some(seg[11]));
        }
        Ok(())
    }

    /// zune's copies: the bytes, a second copy while EXIF/XMP is replaced or extended XMP
    /// is joined, and vector growth (old and new buffer); 256 bytes per segment covers the
    /// per-chunk structs of its vectors.
    fn scratch(&self) -> u64 {
        3 * self.bytes + 256 * self.segments
    }
}

/// JPEG: walks the marker segments from SOI to the first SOS, then on through the scan data
/// to EOI: zune also reads the segments between the scans of a progressive file. Before the
/// first SOS the walk is stricter than zune: any byte but a marker with a length is an error.
fn jpeg(b: &[u8]) -> Result<Header, String> {
    let truncated = || "bad jpeg: truncated header".to_string();
    let mut meta = JpegMeta::default();
    let mut frame = None;
    let mut i = 2;
    loop {
        match b.get(i) {
            None => return Err(truncated()),
            Some(0xff) => {}
            Some(_) => return Err(format!("bad jpeg: expected a marker at byte {i}")),
        }
        while b.get(i) == Some(&0xff) {
            i += 1; // fill bytes
        }
        let Some(&m) = b.get(i) else { return Err(truncated()) };
        match m {
            // zune skips `FF 00` as stuffing and reads a length after RSTn, TEM and SOI.
            0x00 | 0x01 | 0xd0..=0xd8 => return Err(format!("bad jpeg: expected a marker at byte {i}")),
            0xd9 | 0xda if frame.is_none() => return Err("bad jpeg: no frame header (SOF) found".into()),
            0xd9 => return Err("bad jpeg: no image data (SOS) found".into()),
            _ => {}
        }
        i += 1;
        let len = match b.get(i..i + 2) {
            Some(_) => be16(b, i) as usize,
            None => return Err(truncated()),
        };
        if len < 2 {
            return Err(format!("bad jpeg: segment length {len} at byte {i}"));
        }
        let Some(seg) = b.get(i + 2..i + len) else { return Err(truncated()) };
        meta.add(m, seg)?;
        if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) && frame.is_none() {
            frame = Some(sof(m, seg)?);
        }
        i += len;
        if m == 0xda {
            break;
        }
    }
    scan_segments(b, i, &mut meta)?;
    let (mut h, ids) = frame.ok_or_else(truncated)?;
    let coded = |what: &str, how: &str| {
        format!("unsupported jpeg: {what}-coded via {how}; convert it to standard RGB JPEG first")
    };
    let adobe = "Adobe APP14 transform";
    match (h.channels, meta.adobe) {
        (3 | 4, Some(2)) => return Err(coded("YCCK", adobe)),
        (4, Some(_)) => return Err(coded("CMYK", adobe)),
        (4, None) => return Err("unsupported jpeg: CMYK (4 channels); convert it to RGB first".into()),
        (3, Some(0)) => return Err(coded("RGB", adobe)),
        _ => {}
    }
    if ids == Some(*b"RGB") {
        return Err(coded("RGB", "component ids R, G, B"));
    }
    h.scratch_bytes += meta.scratch();
    Ok(h)
}

/// The segments between scans, found the way zune finds them: in scan data `FF 00` is a
/// stuffed byte and `FF D0`..`FF D7` restart markers; EOI ends the image. The walk stops at a
/// segment that does not fit; zune fails there too.
fn scan_segments(b: &[u8], mut i: usize, meta: &mut JpegMeta) -> Result<(), String> {
    while let Some(at) = b.get(i..).and_then(|rest| rest.iter().position(|&x| x == 0xff)) {
        i += at;
        while b.get(i) == Some(&0xff) {
            i += 1;
        }
        let Some(&m) = b.get(i) else { break };
        i += 1;
        match m {
            0x00 | 0xd0..=0xd7 => continue,
            0xd9 => break,
            _ => {}
        }
        let Some(len) = b.get(i..i + 2).map(|_| be16(b, i) as usize).filter(|&l| l >= 2) else { break };
        let Some(seg) = b.get(i + 2..i + len) else { break };
        meta.add(m, seg)?;
        i += len;
    }
    Ok(())
}

/// The frame header, and the component ids when there are three.
fn sof(m: u8, seg: &[u8]) -> Result<(Header, Option<[u8; 3]>), String> {
    match m {
        0xc0..=0xc2 => {}
        0xc3 => return Err("unsupported jpeg: lossless (SOF3)".into()),
        0xc9..=0xcb => return Err("unsupported jpeg: arithmetic coding".into()),
        _ => return Err(format!("unsupported jpeg: hierarchical coding (SOF{})", m - 0xc0)),
    }
    if seg.len() < 6 {
        return Err("bad jpeg: truncated header".into());
    }
    let (p, h, w, nf) = (seg[0], be16(seg, 1), be16(seg, 3), seg[5]);
    if p != 8 {
        return Err(format!("unsupported jpeg: {p}-bit samples (only 8-bit)"));
    }
    if h == 0 {
        return Err("unsupported jpeg: height 0 (DNL marker)".into());
    }
    if !matches!(nf, 1 | 3 | 4) {
        return Err(format!("unsupported jpeg: {nf} colour components (only 1 or 3)"));
    }
    if seg.len() < 6 + 3 * usize::from(nf) {
        return Err("bad jpeg: truncated header".into());
    }
    let ids = (nf == 3).then(|| [seg[6], seg[9], seg[12]]);
    // Progressive and non-interleaved scans keep every DCT coefficient (2 bytes per sample);
    // MCU padding adds at most 31 px per side.
    let coeffs = 2 * u64::from(nf) * (u64::from(w) + 31) * (u64::from(h) + 31);
    let header = Header {
        format: Format::Jpeg,
        width: w,
        height: h,
        channels: nf,
        alpha: false,
        scratch_bytes: coeffs + MIB,
        tables_bytes: 0,
    };
    Ok((header, ids))
}

/// The chunk at `i`: fourcc, size, payload offset. `None` past the end. The size is clamped
/// to the bytes present: image-webp reads from the file and cannot read more.
fn chunk_at(b: &[u8], i: usize) -> Option<(&[u8], u64, usize)> {
    let head = b.get(i..i.checked_add(8)?)?;
    let present = (b.len() - (i + 8)) as u64;
    Some((&head[..4], u64::from(le32(head, 4)).min(present), i + 8))
}

/// Huffman tables image-webp may build for a lossless bitstream of `n` bytes (measured at
/// most 181 bytes per input byte; 300 is the bound from reading its source).
fn vp8l_tables(n: u64) -> u64 {
    n.saturating_mul(300).min(3 << 30)
}

/// WebP: the first chunk, and for the extended format (VP8X) every chunk after it.
fn webp(b: &[u8]) -> Result<Header, String> {
    let truncated = || "bad webp: truncated header".to_string();
    let animated = || "unsupported webp: animated; only still images are supported".to_string();
    let no_image = || "bad webp: no image data (VP8/VP8L chunk)".to_string();
    let (fourcc, size, start) = chunk_at(b, 12).ok_or_else(truncated)?;
    // `scratch` includes `tables`.
    let header = |w: u32, h: u32, alpha: bool, scratch: u64, tables: u64| Header {
        format: Format::Webp,
        width: w,
        height: h,
        channels: if alpha { 4 } else { 3 },
        alpha,
        scratch_bytes: scratch + MIB,
        tables_bytes: tables,
    };
    match fourcc {
        b"VP8 " => {
            let (w, h) = vp8_dims(b, start)?;
            Ok(header(w, h, false, lossy_scratch(w, h, size), 0))
        }
        b"VP8L" => {
            let (w, h, alpha) = vp8l_dims(b, start)?;
            Ok(header(w, h, alpha, lossless_scratch(w, h, size), vp8l_tables(size)))
        }
        b"VP8X" => {
            let x = b.get(start..start + 10).ok_or_else(truncated)?;
            if size != 10 {
                return Err("bad webp: VP8X chunk is not 10 bytes".into());
            }
            if x[0] & 0x02 != 0 {
                return Err(animated());
            }
            let alpha = x[0] & 0x10 != 0;
            let (cw, ch) = (le24(x, 4) + 1, le24(x, 7) + 1);
            // image-webp keeps the first chunk of each kind and reads frames out of ANMF chunks
            // even without the animation flag, so every chunk is looked at.
            let (mut image, mut alph) = (None, None);
            let mut i = start + 10;
            while let Some((fourcc, size, start)) = chunk_at(b, i) {
                match fourcc {
                    b"ANIM" | b"ANMF" => return Err(animated()),
                    b"ALPH" => alph = alph.or(Some(size)),
                    b"VP8 " | b"VP8L" => image = image.or(Some((fourcc, size, start))),
                    _ => {}
                }
                match usize::try_from(size + (size & 1)).ok().and_then(|s| start.checked_add(s)) {
                    Some(next) => i = next,
                    None => break,
                }
            }
            let (kind, size, start) = image.ok_or_else(no_image)?;
            let (w, h, scratch, tables) = if kind == b"VP8 " {
                let (w, h) = vp8_dims(b, start)?;
                let tables = if alpha { vp8l_tables(alph.unwrap_or(0)) } else { 0 };
                let alpha_scratch = if alpha { 5 * px(w, h) + tables } else { 0 };
                (w, h, lossy_scratch(w, h, size) + alpha_scratch, tables)
            } else {
                let (w, h, _) = vp8l_dims(b, start)?;
                (w, h, lossless_scratch(w, h, size), vp8l_tables(size))
            };
            if (w, h) != (cw, ch) {
                return Err(format!("bad webp: canvas is {cw}x{ch} but the image data is {w}x{h}"));
            }
            Ok(header(w, h, alpha, scratch, tables))
        }
        _ => Err(no_image()),
    }
}

fn px(w: u32, h: u32) -> u64 {
    u64::from(w) * u64::from(h)
}

/// Lossy: Y, U and V planes padded to whole macroblocks (1.5 bytes per padded pixel, 2 with
/// per-macroblock state), fixed decoder state, and the partitions copied out of the chunk:
/// the last one is read with `read_to_end` (capacity up to twice its size, old and new
/// buffer while it grows) and then copied, so 4 bytes per chunk byte.
fn lossy_scratch(w: u32, h: u32, chunk_len: u64) -> u64 {
    2 * px(w.div_ceil(16) * 16, h.div_ceil(16) * 16) + 16 * MIB + 4 * chunk_len
}

/// Lossless: a 4-byte-per-pixel frame when the output has no alpha, transform images, and
/// the Huffman tables.
fn lossless_scratch(w: u32, h: u32, chunk_len: u64) -> u64 {
    5 * px(w, h) + vp8l_tables(chunk_len)
}

/// Width and height from a VP8 key frame header (14 bits each).
fn vp8_dims(b: &[u8], at: usize) -> Result<(u32, u32), String> {
    let f = b.get(at..at + 10).ok_or("bad webp: truncated header")?;
    if f[3..6] != [0x9d, 0x01, 0x2a] {
        return Err("bad webp: VP8 start code missing".into());
    }
    let side = |i: usize| u32::from(u16::from_le_bytes([f[i], f[i + 1]]) & 0x3fff);
    Ok((side(6), side(8)))
}

/// Width, height and the alpha hint from a VP8L header.
fn vp8l_dims(b: &[u8], at: usize) -> Result<(u32, u32, bool), String> {
    let f = b.get(at..at + 5).ok_or("bad webp: truncated header")?;
    if f[0] != 0x2f {
        return Err("bad webp: VP8L signature missing".into());
    }
    let bits = le32(f, 1);
    Ok(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1, (bits >> 28) & 1 == 1))
}
