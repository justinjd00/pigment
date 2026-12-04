//! Regression tests for the M1b review, group 1 (codecs and memory limits). Each test is
//! named after the defect it pins; every hostile input is built here from the committed
//! files in `tests/data/`.

use pigment_core::{Image, Limits};
use pigment_io::{Format, decode, decode_with_header, encode_for_path, encode_scratch, peek_header};
use std::path::PathBuf;

const MIB: u64 = 1 << 20;

fn input(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn err(bytes: &[u8]) -> String {
    decode(bytes, &Limits::default()).unwrap_err()
}

/// Offset of the first marker segment for which `is` holds, in a well-formed JPEG header.
fn segment_at(jpg: &[u8], is: impl Fn(u8) -> bool) -> usize {
    let mut i = 2;
    loop {
        assert_eq!(jpg[i], 0xff, "marker at {i}");
        if is(jpg[i + 1]) {
            return i;
        }
        i += 2 + usize::from(u16::from_be_bytes([jpg[i + 2], jpg[i + 3]]));
    }
}

/// Offset just past the segment that starts at `at`.
fn segment_end(jpg: &[u8], at: usize) -> usize {
    at + 2 + usize::from(u16::from_be_bytes([jpg[at + 2], jpg[at + 3]]))
}

fn sof_at(jpg: &[u8]) -> usize {
    segment_at(jpg, |m| m == 0xc0 || m == 0xc2)
}

/// `jpg` with `seg` inserted at byte `at`.
fn insert(jpg: &[u8], at: usize, seg: &[u8]) -> Vec<u8> {
    [&jpg[..at], seg, &jpg[at..]].concat()
}

/// A marker segment `FF m` with `payload`.
fn segment(m: u8, payload: &[u8]) -> Vec<u8> {
    let mut s = vec![0xff, m];
    s.extend_from_slice(&(payload.len() as u16 + 2).to_be_bytes());
    s.extend_from_slice(payload);
    s
}

/// One extended-XMP APP1 segment (81 bytes) that never completes its set (offset 1), as in
/// the review's repro: zune keeps every one and re-sorts all of them after each marker.
fn ext_xmp() -> Vec<u8> {
    let mut p = b"http://ns.adobe.com/xmp/extension/\0".to_vec();
    p.extend_from_slice(&[b'A'; 32]); // GUID
    p.extend_from_slice(&1000u32.to_be_bytes()); // full length
    p.extend_from_slice(&1u32.to_be_bytes()); // offset
    p.extend_from_slice(&[0; 2]);
    segment(0xe1, &p)
}

const XMP_CAP: &str = "unsupported jpeg: more than 64 extended XMP segments; remove the XMP metadata first";

#[test]
fn jpeg_extended_xmp_flood_is_refused() {
    let base = input("s61_q90_444.jpg");
    let xmp = ext_xmp();
    assert_eq!(xmp.len(), 81);
    // Up to 64 segments (about 4 MB of XMP in a real file) decode as before.
    let ok = insert(&base, 2, &xmp.repeat(64));
    assert_eq!(decode(&ok, &Limits::default()).unwrap(), decode(&base, &Limits::default()).unwrap());
    // One more is refused by the header walk, before zune sees the file.
    assert_eq!(err(&insert(&base, 2, &xmp.repeat(65))), XMP_CAP);
    // The walk covers the segments between SOF and SOS too.
    let after_sof = segment_end(&base, sof_at(&base));
    assert_eq!(err(&insert(&base, after_sof, &xmp.repeat(65))), XMP_CAP);
    // And between the scans of a progressive file, counted with those before the first SOS.
    let prog = input("s61_q90_prog.jpg");
    let sos = segment_at(&prog, |m| m == 0xda);
    let second = sos + 2 + prog[sos + 2..].windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    let split = insert(&insert(&prog, second, &xmp.repeat(25)), 2, &xmp.repeat(40));
    assert_eq!(err(&split), XMP_CAP);
    // `FF 00` where a marker belongs is refused: zune skips it as stuffing, so a walk that read
    // it as a segment could be made to jump over segments zune parses.
    let hidden = [&[0xff, 0xd8, 0xff, 0x00][..], &xmp.repeat(65), &base[2..]].concat();
    assert_eq!(err(&hidden), "bad jpeg: expected a marker at byte 3");
    // A frame header and then EOI: no scan data.
    let sos = segment_at(&base, |m| m == 0xda);
    assert_eq!(err(&[&base[..sos], &[0xff, 0xd9][..]].concat()), "bad jpeg: no image data (SOS) found");
    // So are standalone markers (RSTn, TEM, SOI) before the scan data: zune reads a length
    // after them, a walk that does not would lose step with it.
    for m in [0x01, 0xd0, 0xd7, 0xd8] {
        assert_eq!(err(&insert(&base, 2, &[0xff, m])), "bad jpeg: expected a marker at byte 3", "FF {m:02X}");
    }
}

/// An APP2 ICC chunk with `n` bytes of profile data.
fn icc_chunk(n: usize) -> Vec<u8> {
    let mut p = b"ICC_PROFILE\0".to_vec();
    p.extend_from_slice(&[1, 1]);
    p.extend(std::iter::repeat_n(7u8, n));
    segment(0xe2, &p)
}

#[test]
fn jpeg_metadata_copies_are_reserved() {
    // zune copies every APP1 (EXIF, XMP), APP2 (ICC, MPF, gain map) and APP13 (IPTC) segment
    // it reads, and keeps every ICC chunk: the header reserves 3 bytes per payload byte plus
    // 256 per segment for its vectors. APP0, APP14 and COM are skipped unread.
    let base = input("s61_q90_444.jpg");
    let plain = peek_header(&base).unwrap().scratch_bytes;
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend_from_slice(&[0; 1000]);
    let segs = [icc_chunk(1), icc_chunk(500), segment(0xe1, &exif), segment(0xed, &[9; 40])];
    let payload: u64 = segs.iter().map(|s| s.len() as u64 - 4).sum();
    let skipped = [segment(0xe0, &[1; 300]), segment(0xfe, &[2; 300]), segment(0xe5, &[3; 300])];
    let file = insert(&base, 2, &[segs.concat(), skipped.concat()].concat());
    let h = peek_header(&file).unwrap();
    assert_eq!(h.scratch_bytes, plain + 3 * payload + 256 * segs.len() as u64);
    assert_eq!(decode_with_header(&file, &h).unwrap(), decode(&base, &Limits::default()).unwrap());
    // A flood of the smallest ICC chunks (19 bytes each) reserves about 15 bytes per file byte.
    let flood = insert(&base, 2, &icc_chunk(1).repeat(10_000));
    assert_eq!(peek_header(&flood).unwrap().scratch_bytes, plain + 10_000 * (3 * 15 + 256));
}

const RGB_IDS: &str = "unsupported jpeg: RGB-coded via component ids R, G, B; convert it to standard RGB JPEG first";
const RGB_ADOBE: &str = "unsupported jpeg: RGB-coded via Adobe APP14 transform; convert it to standard RGB JPEG first";
const YCCK_ADOBE: &str =
    "unsupported jpeg: YCCK-coded via Adobe APP14 transform; convert it to standard RGB JPEG first";

/// An Adobe APP14 segment with the given colour transform.
fn adobe(transform: u8) -> Vec<u8> {
    let mut p = b"Adobe".to_vec();
    p.extend_from_slice(&[0, 100, 0, 0, 0, 0, transform]);
    segment(0xee, &p)
}

#[test]
fn jpeg_rgb_coded_is_refused_by_name_not_debug() {
    let base = input("s61_q90_444.jpg");
    // Component ids 'R', 'G', 'B' (jpegli's RGB JPEGs): zune cannot convert them to RGBA.
    let mut ids = base.clone();
    let s = sof_at(&ids) + 4;
    let sos = segment_at(&ids, |m| m == 0xda) + 4;
    for (k, id) in b"RGB".iter().copied().enumerate() {
        ids[s + 6 + 3 * k] = id;
        ids[sos + 1 + 2 * k] = id;
    }
    assert_eq!(err(&ids), RGB_IDS);
    // An Adobe APP14 after the SOF gives the same text as one before it.
    let after_sof = segment_end(&base, sof_at(&base));
    assert_eq!(err(&insert(&base, after_sof, &adobe(0))), RGB_ADOBE);
    assert_eq!(err(&insert(&base, after_sof, &adobe(2))), YCCK_ADOBE);
    assert_eq!(err(&insert(&base, 2, &adobe(0))), RGB_ADOBE);
    // Between scans too, even after a transform-1 segment.
    let prog = input("s61_q90_prog.jpg");
    let sos = segment_at(&prog, |m| m == 0xda);
    let second = sos + 2 + prog[sos + 2..].windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    assert_eq!(err(&insert(&insert(&prog, second, &adobe(2)), 2, &adobe(1))), YCCK_ADOBE);
    // Transform 1 is ordinary YCbCr wherever it is.
    assert_eq!(
        decode(&insert(&base, after_sof, &adobe(1)), &Limits::default()).unwrap(),
        decode(&base, &Limits::default()).unwrap()
    );
}

#[test]
fn codec_error_text_is_one_line_without_quotes() {
    // A progressive file cut inside a segment between two scans: the header walk is fine,
    // zune fails while decoding with an I/O error whose text ends in a newline.
    let prog = input("s61_q90_prog.jpg");
    let sos = segment_at(&prog, |m| m == 0xda);
    let second = sos + 2 + prog[sos + 2..].windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    let cut = &prog[..second + 6];
    let e = err(cut);
    assert!(e.starts_with("bad jpeg: "), "{e}");
    assert!(!e.chars().any(char::is_control), "{e:?}");
    assert!(!e.contains('"'), "{e:?}");
    assert_eq!(e, e.trim(), "{e:?}");
    // zune's own messages lose the Debug quotes.
    let base = input("s61_q90_444.jpg");
    let sos = segment_end(&base, segment_at(&base, |m| m == 0xda));
    let mut bad = base[..sos + 100].to_vec();
    bad.extend_from_slice(&[0xff, 0x05]);
    bad.extend_from_slice(&base[sos + 100..]);
    let e = err(&bad);
    assert!(e.starts_with("bad jpeg: ") && !e.contains('"') && !e.chars().any(char::is_control), "{e:?}");
}

/// A RIFF/WEBP file holding `chunks`.
fn riff(chunks: &[u8]) -> Vec<u8> {
    let mut f = b"RIFF".to_vec();
    f.extend_from_slice(&(4 + chunks.len() as u32).to_le_bytes());
    f.extend_from_slice(b"WEBP");
    f.extend_from_slice(chunks);
    f
}

#[test]
fn webp_lossy_scratch_covers_partition_copy() {
    // image-webp reads the last partition with read_to_end (capacity grows to the next power
    // of two) and then copies it: about 3x the chunk, so 4x is reserved.
    let f = input("ff_lossy.webp");
    let len = u64::from(u32::from_le_bytes(f[16..20].try_into().unwrap()));
    let planes = 2 * 64 * 48 + 16 * MIB;
    assert_eq!(peek_header(&f).unwrap().scratch_bytes, planes + 4 * len + MIB);
    // A large last partition (zeros appended to the chunk) still decodes, and is reserved.
    let mut chunk = f[12..].to_vec();
    chunk.extend(std::iter::repeat_n(0u8, 1 << 20));
    let n = chunk.len() as u32 - 8;
    chunk[4..8].copy_from_slice(&n.to_le_bytes());
    let big = riff(&chunk);
    let h = peek_header(&big).unwrap();
    assert_eq!(h.scratch_bytes, planes + 4 * u64::from(n) + MIB);
    assert_eq!(decode_with_header(&big, &h).unwrap(), decode(&f, &Limits::default()).unwrap());
}

#[test]
fn webp_chunk_size_is_clamped_to_the_file() {
    // A size field far past the end of the file reserved scratch for bytes that do not
    // exist (3 GiB for a 1 KB file); image-webp can never read past the file.
    for (name, at) in [("ff_lossy.webp", 16), ("ff_lossless_alpha.webp", 16)] {
        let mut f = input(name);
        let honest = peek_header(&f).unwrap();
        let present = (f.len() - 20) as u32;
        f[at..at + 4].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
        let mut want = f.clone();
        want[at..at + 4].copy_from_slice(&present.to_le_bytes());
        let lying = peek_header(&f).unwrap();
        assert_eq!(lying, peek_header(&want).unwrap(), "{name}");
        // At most the padding byte of an odd-sized chunk more than the honest file.
        assert!(lying.scratch_bytes <= honest.scratch_bytes + 300, "{name}: {lying:?} vs {honest:?}");
    }
    // A file cut inside its VP8X chunk is still a truncated header.
    let f = input("ff_lossy_alpha.webp");
    assert_eq!(&f[12..16], b"VP8X");
    assert_eq!(peek_header(&f[..25]).unwrap_err(), "bad webp: truncated header");
    // An ALPH chunk that claims the rest of the file hides the image chunk after it, as it
    // does from image-webp: a format error, not a 3 GiB reservation.
    let mut f = input("ff_lossy_alpha.webp");
    assert_eq!(&f[30..34], b"ALPH");
    f[34..38].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
    assert_eq!(peek_header(&f).unwrap_err(), "bad webp: no image data (VP8/VP8L chunk)");
}

#[test]
fn png_save_scratch_covers_zlib_growth() {
    // png's zlib buffer doubles; with the old and new buffer both counted, noise measured up
    // to 16.98 B/px, over the 16 that were reserved.
    assert_eq!(encode_scratch(Format::Png, 100, 10), 17 * 1000 + MIB);
    // JPEG: the capped output buffer, plus its shrink to the file size (old and new buffer).
    assert_eq!(encode_scratch(Format::Jpeg, 100, 10), 2 * (6 * 1000 + 64 * 1024) + MIB);
    assert_eq!(encode_scratch(Format::Webp, 100, 10), 16 * 1000 + MIB);
}

/// A PNG of `w` x `h` with `color` and `depth`, each row the same bytes, plus `extra` chunks
/// before IDAT.
fn png_file(w: u32, h: u32, color: png::ColorType, depth: png::BitDepth, extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let bpp = color.samples() * if depth == png::BitDepth::Sixteen { 2 } else { 1 };
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(color);
    enc.set_depth(depth);
    let mut wr = enc.write_header().unwrap();
    for (kind, data) in extra {
        wr.write_chunk(png::chunk::ChunkType(**kind), data).unwrap();
    }
    wr.write_image_data(&vec![0x5a; w as usize * h as usize * bpp]).unwrap();
    wr.finish().unwrap();
    out
}

#[test]
fn png_decode_scratch_grows_with_row_width() {
    use png::{BitDepth, ColorType};
    // png's unfilter and row buffers hold about 12 rows of the widest row (8 bytes per pixel
    // for 16-bit RGBA): 3.2 MB at 32768 px, over the fixed 1 MiB that was reserved.
    let wide = png_file(32768, 4, ColorType::Rgba, BitDepth::Sixteen, &[]);
    let h = peek_header(&wide).unwrap();
    assert_eq!(h.scratch_bytes, MIB + 16 * (8 * 32768 + 1));
    let img = decode_with_header(&wide, &h).unwrap();
    assert_eq!((img.width(), img.height()), (32768, 4));
    let narrow = png_file(7, 5, ColorType::Grayscale, BitDepth::Eight, &[]);
    assert_eq!(peek_header(&narrow).unwrap().scratch_bytes, MIB + 16 * (8 * 7 + 1));
}

#[test]
fn png_exif_chunk_is_reserved() {
    use png::{BitDepth, ColorType};
    // png buffers an eXIf chunk whole (its capacity doubling) and then clones it.
    let exif = vec![0x4d; 70_000];
    let f = png_file(64, 64, ColorType::Rgba, BitDepth::Eight, &[(b"eXIf", exif.clone())]);
    let h = peek_header(&f).unwrap();
    assert_eq!(h.scratch_bytes, MIB + 16 * (8 * 64 + 1) + 3 * 70_000);
    assert_eq!((decode_with_header(&f, &h).unwrap().width()), 64);
    // A private chunk of the same size is skipped unread and reserves nothing.
    let f = png_file(64, 64, ColorType::Rgba, BitDepth::Eight, &[(b"prVt", exif)]);
    assert_eq!(peek_header(&f).unwrap().scratch_bytes, MIB + 16 * (8 * 64 + 1));
    // An eXIf length past the end of the file counts only the bytes present, so a small
    // corrupt file is a format error, not a 6 GiB budget error.
    let mut f = png_file(64, 64, ColorType::Rgba, BitDepth::Eight, &[(b"eXIf", vec![0x4d; 100])]);
    let at = f.windows(4).position(|w| w == b"eXIf").unwrap() - 4;
    f[at..at + 4].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
    let present = (f.len() - (at + 8)) as u64;
    let h = peek_header(&f).unwrap();
    assert_eq!(h.scratch_bytes, MIB + 16 * (8 * 64 + 1) + 3 * present);
    let e = decode_with_header(&f, &h).unwrap_err();
    assert!(e.starts_with("bad png: "), "{e}");
}

#[test]
fn encoded_output_holds_no_spare_capacity() {
    // The budget charges an encoded file's length; its buffer must not keep the encoder's
    // worst-case capacity (about 5 B/px for PNG, 6 B/px for JPEG), or repeated saves of a
    // flat image pinned gigabytes the budget never saw.
    let img = Image::filled(600, 500, [40, 80, 120, 255]);
    for path in ["o.png", "o.jpg", "o.webp"] {
        let enc = encode_for_path(path, &img, None).unwrap();
        assert!(enc.bytes.len() < 600 * 500 / 10, "{path}: {}", enc.bytes.len());
        assert_eq!(enc.bytes.capacity(), enc.bytes.len(), "{path}");
    }
}
