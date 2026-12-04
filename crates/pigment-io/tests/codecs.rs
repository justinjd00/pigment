//! M1b codec layer: `peek_header` bounds every decoder before it allocates, inputs Pigment
//! does not support are refused with a fixed text, and PNG decodes in place.
//!
//! Inputs are the committed files in `tests/data/` (see `det_codecs.rs`) plus:
//! - `s61_cmyk.jpg`: the s61 image encoded as CMYK by jpeg-encoder 0.7.1 (q85; it writes an
//!   Adobe APP14 segment with transform 0).
//! - `ff_animated.webp`: a 128x96 animation with 5 ANMF frames, made with ffmpeg and its
//!   libwebp like the other `ff_*` inputs.
//! - `vp8l_groups_256.webp`: a 1x1 lossless image with 256 Huffman groups of 5 codes each,
//!   crafted by hand (the 65536-group version is generated in `crates/pigment/tests/m1b_codecs.rs`).
//!
//! Every other bad input is crafted here from those bytes.

use pigment_core::fixtures::{self, Rng};
use pigment_core::{Image, Limits};
use pigment_io::{Format, Header, decode, decode_with_header, encode_png, peek_header};
use std::path::PathBuf;

fn data_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data")
}

fn input(name: &str) -> Vec<u8> {
    let p = data_dir().join(name);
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

/// Offset of the first SOFn marker (`FF Cn`).
fn sof_at(jpg: &[u8]) -> usize {
    segment_at(jpg, |m| matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc))
}

/// `jpg` with its frame header's height and width replaced.
fn with_dims(mut jpg: Vec<u8>, w: u16, h: u16) -> Vec<u8> {
    let s = sof_at(&jpg);
    jpg[s + 5..s + 7].copy_from_slice(&h.to_be_bytes());
    jpg[s + 7..s + 9].copy_from_slice(&w.to_be_bytes());
    jpg
}

/// `jpg` with `seg` (a whole marker segment) inserted right after SOI.
fn with_segment(jpg: &[u8], seg: &[u8]) -> Vec<u8> {
    [&jpg[..2], seg, &jpg[2..]].concat()
}

/// An Adobe APP14 segment with the given colour transform (0 = none, 1 = YCbCr, 2 = YCCK).
fn adobe(transform: u8) -> Vec<u8> {
    let mut seg = vec![0xff, 0xee, 0, 14];
    seg.extend_from_slice(b"Adobe");
    seg.extend_from_slice(&[0, 100, 0, 0, 0, 0, transform]);
    seg
}

fn chunk(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut c = fourcc.to_vec();
    c.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    c.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        c.push(0);
    }
    c
}

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body = chunks.concat();
    let mut f = b"RIFF".to_vec();
    f.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
    f.extend_from_slice(b"WEBP");
    f.extend_from_slice(&body);
    f
}

/// A VP8X payload: flags, then the canvas size.
fn vp8x(flags: u8, w: u32, h: u32) -> Vec<u8> {
    let mut p = vec![flags, 0, 0, 0];
    p.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    p.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    p
}

/// The whole `VP8 ` chunk of the committed 61x37 lossy file.
fn vp8_chunk() -> Vec<u8> {
    let f = input("ff_lossy.webp");
    assert_eq!(&f[12..16], b"VP8 ");
    f[12..].to_vec()
}

/// A `VP8 ` chunk whose frame header claims `w` x `h` (the data stays 61x37).
fn vp8_chunk_claiming(w: u16, h: u16) -> Vec<u8> {
    // fourcc, size, then the payload: 3-byte tag, start code, 14-bit width and height.
    let mut c = vp8_chunk();
    c[14..16].copy_from_slice(&w.to_le_bytes());
    c[16..18].copy_from_slice(&h.to_le_bytes());
    c
}

/// A `VP8L` chunk header (signature + 14-bit sizes) for `w` x `h`, with a few payload bytes.
fn vp8l_chunk(w: u32, h: u32, alpha: bool) -> Vec<u8> {
    let bits = (w - 1) | (h - 1) << 14 | u32::from(alpha) << 28;
    let mut p = vec![0x2f];
    p.extend_from_slice(&bits.to_le_bytes());
    p.extend_from_slice(&[0; 8]);
    chunk(b"VP8L", &p)
}

const ANIMATED: &str = "unsupported webp: animated; only still images are supported";

#[test]
fn bomb_jpeg_sof_65535() {
    let bomb = with_dims(input("s61_q90_444.jpg"), 65535, 65535);
    assert!(bomb.len() < 3000);
    // peek reads the frame header without any decoder; the size check refuses it.
    let h = peek_header(&bomb).unwrap();
    assert_eq!((h.format, h.width, h.height), (Format::Jpeg, 65535, 65535));
    assert_eq!(err(&bomb), "image is 65535x65535; max side is 32768 (limit max_side)");
}

#[test]
fn bomb_jpeg_sof_16384_pixels() {
    let bomb = with_dims(input("s61_q90_444.jpg"), 16384, 16384);
    assert_eq!(err(&bomb), "image is 16384x16384 = 268435456 px; max is 100000000 px (limit max_pixels)");
}

#[test]
fn bomb_jpeg_ff00_differential() {
    // `FF 00` right after SOI: zune skips it as stuffing and goes on to the real 8000x8000
    // progressive frame; a naive marker walk reads it as a segment whose length (`FF E0`)
    // jumps over that frame to a 1x1 SOF. The header walk refuses `FF 00` (M1b review), and
    // the decoder, bounded by a 1x1 header, must still refuse the frame it actually finds.
    let body = with_dims(input("s61_q90_prog.jpg"), 8000, 8000)[2..].to_vec();
    let mut bomb = vec![0xff, 0xd8, 0xff, 0x00];
    bomb.extend_from_slice(&body);
    let target = 4 + usize::from(u16::from_be_bytes([body[0], body[1]]));
    assert!(bomb.len() <= target);
    bomb.resize(target, 0);
    bomb.extend_from_slice(&[0xff, 0xc0, 0, 17, 8, 0, 1, 0, 1, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    assert_eq!(err(&bomb), "bad jpeg: expected a marker at byte 3");
    let h = Header {
        format: Format::Jpeg,
        width: 1,
        height: 1,
        channels: 3,
        alpha: false,
        scratch_bytes: 0,
        tables_bytes: 0,
    };
    let start = std::time::Instant::now();
    assert_eq!(decode_with_header(&bomb, &h).unwrap_err(), "bad jpeg: frame header differs from the first SOF");
    assert!(start.elapsed().as_secs() < 2, "nothing may be decoded");
}

#[test]
fn bomb_webp_vp8x() {
    // Canvas 1x1, image data 61x37.
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 1, 1)), vp8_chunk()]);
    assert_eq!(err(&f), "bad webp: canvas is 1x1 but the image data is 61x37");
    // Canvas 61x37, inner frame header 16383x16383.
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 61, 37)), vp8_chunk_claiming(16383, 16383)]);
    assert_eq!(err(&f), "bad webp: canvas is 61x37 but the image data is 16383x16383");
    // Canvas and data agree at 16384x16384: the pixel limit refuses it.
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 16384, 16384)), vp8l_chunk(16384, 16384, false)]);
    let h = peek_header(&f).unwrap();
    assert_eq!((h.width, h.height), (16384, 16384));
    assert_eq!(err(&f), "image is 16384x16384 = 268435456 px; max is 100000000 px (limit max_pixels)");
    // A 24-bit canvas side larger than any image data can have.
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 16_777_216, 1)), vp8_chunk()]);
    assert_eq!(err(&f), "bad webp: canvas is 16777216x1 but the image data is 61x37");
    // The same checks hold for a plain VP8 file whose header claims 16383x16383.
    let f = riff(&[vp8_chunk_claiming(16383, 16383)]);
    assert_eq!(err(&f), "image is 16383x16383 = 268402689 px; max is 100000000 px (limit max_pixels)");
}

#[test]
fn bomb_webp_vp8x_size() {
    // VP8X declares 18 bytes: image-webp would walk the chunks from offset 38 and find the
    // 16383x16383 frame, a walk from the fixed offset 30 would see a JUNK chunk hiding it and
    // then a small frame.
    let big = vp8_chunk_claiming(16383, 16383);
    let small = chunk(b"VP8 ", &[0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 1, 0, 1, 0]);
    let mut vp8x_18 = b"VP8X".to_vec();
    vp8x_18.extend_from_slice(&18u32.to_le_bytes());
    vp8x_18.extend_from_slice(&vp8x(0, 1, 1));
    let mut junk = b"JUNK".to_vec();
    junk.extend_from_slice(&(big.len() as u32).to_le_bytes());
    let f = riff(&[vp8x_18, junk, big, small]);
    assert_eq!(err(&f), "bad webp: VP8X chunk is not 10 bytes");
}

#[test]
fn m1b_animated_webp_flags_and_chunks() {
    // libwebp's animation.
    assert_eq!(err(&input("ff_animated.webp")), ANIMATED);
    // Hand-made: the animation flag alone, and ANIM/ANMF chunks without the flag.
    let f = riff(&[chunk(b"VP8X", &vp8x(0x02, 61, 37)), vp8_chunk()]);
    assert_eq!(err(&f), ANIMATED);
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 61, 37)), chunk(b"ANIM", &[0; 6]), vp8_chunk()]);
    assert_eq!(err(&f), ANIMATED);
    let mut anmf = vec![0; 16];
    anmf.extend_from_slice(&vp8_chunk());
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 61, 37)), vp8_chunk(), chunk(b"ANMF", &anmf)]);
    assert_eq!(err(&f), ANIMATED);
}

#[test]
fn m1b_webp_header_errors() {
    assert_eq!(err(b"RIFF\x04\0\0\0WEBP"), "bad webp: truncated header");
    assert_eq!(err(&riff(&[chunk(b"ICCP", &[0; 4])])), "bad webp: no image data (VP8/VP8L chunk)");
    assert_eq!(
        err(&riff(&[chunk(b"VP8X", &vp8x(0, 61, 37)), chunk(b"EXIF", &[0; 6])])),
        "bad webp: no image data (VP8/VP8L chunk)"
    );
    // The image chunk may come after unknown chunks, and an odd chunk size is padded.
    let f = riff(&[chunk(b"VP8X", &vp8x(0, 61, 37)), chunk(b"XYZW", &[1, 2, 3]), vp8_chunk()]);
    let img = decode(&f, &Limits::default()).unwrap();
    assert_eq!((img.width(), img.height()), (61, 37));
    // The alpha flag without an ALPH chunk: image-webp fails when it looks for the alpha data.
    let f = riff(&[chunk(b"VP8X", &vp8x(0x10, 61, 37)), vp8_chunk()]);
    assert!(err(&f).starts_with("bad webp: "), "{}", err(&f));
    // A header that does not match the file is refused, never trusted.
    let bytes = input("ff_lossy.webp");
    let differs = "bad webp: header differs from the image data";
    let mut h = peek_header(&bytes).unwrap();
    h.alpha = true;
    assert_eq!(decode_with_header(&bytes, &h).unwrap_err(), differs);
    let mut h = peek_header(&bytes).unwrap();
    h.width = 60;
    assert_eq!(decode_with_header(&bytes, &h).unwrap_err(), differs);
    let bytes = input("ff_animated.webp");
    let h = Header {
        format: Format::Webp,
        width: 128,
        height: 96,
        channels: 3,
        alpha: false,
        scratch_bytes: 0,
        tables_bytes: 0,
    };
    assert_eq!(decode_with_header(&bytes, &h).unwrap_err(), differs);
}

#[test]
fn m1b_jpeg_rejects() {
    let base = input("s61_q90_444.jpg");
    let s = sof_at(&base);
    let patched = |at: usize, v: u8| {
        let mut j = base.clone();
        j[at] = v;
        j
    };
    assert_eq!(err(&patched(s + 4, 12)), "unsupported jpeg: 12-bit samples (only 8-bit)");
    assert_eq!(err(&patched(s + 1, 0xc9)), "unsupported jpeg: arithmetic coding");
    assert_eq!(err(&patched(s + 1, 0xca)), "unsupported jpeg: arithmetic coding");
    assert_eq!(err(&patched(s + 1, 0xc3)), "unsupported jpeg: lossless (SOF3)");
    assert_eq!(err(&patched(s + 1, 0xc5)), "unsupported jpeg: hierarchical coding (SOF5)");
    assert_eq!(err(&patched(s + 1, 0xcf)), "unsupported jpeg: hierarchical coding (SOF15)");
    let mut dnl = base.clone();
    dnl[s + 5..s + 7].copy_from_slice(&[0, 0]);
    assert_eq!(err(&dnl), "unsupported jpeg: height 0 (DNL marker)");
    // CMYK with jpeg-encoder's Adobe segment (transform 0), without it, and as YCCK.
    let cmyk = input("s61_cmyk.jpg");
    assert_eq!(
        err(&cmyk),
        "unsupported jpeg: CMYK-coded via Adobe APP14 transform; convert it to standard RGB JPEG first"
    );
    let app14 = segment_at(&cmyk, |m| m == 0xee);
    let len = usize::from(u16::from_be_bytes([cmyk[app14 + 2], cmyk[app14 + 3]]));
    let plain = [&cmyk[..app14], &cmyk[app14 + 2 + len..]].concat();
    assert_eq!(err(&plain), "unsupported jpeg: CMYK (4 channels); convert it to RGB first");
    let mut ycck = cmyk.clone();
    ycck[app14 + 2 + len - 1] = 2;
    assert_eq!(
        err(&ycck),
        "unsupported jpeg: YCCK-coded via Adobe APP14 transform; convert it to standard RGB JPEG first"
    );
    // Adobe transform 0 on a 3-component file: the samples are RGB, not YCbCr.
    assert_eq!(
        err(&with_segment(&base, &adobe(0))),
        "unsupported jpeg: RGB-coded via Adobe APP14 transform; convert it to standard RGB JPEG first"
    );
    // Transform 1 is ordinary YCbCr and decodes like the file without the segment.
    let plain_img = decode(&base, &Limits::default()).unwrap();
    assert_eq!(decode(&with_segment(&base, &adobe(1)), &Limits::default()).unwrap(), plain_img);
    // A setup marker inside the scan data, then EOI: zune stops early and reports success.
    let sos = segment_at(&base, |m| m == 0xda);
    let mut early = base[..sos + 200].to_vec();
    early.extend_from_slice(&[0xff, 0xdb, 0, 67, 0]);
    early.extend_from_slice(&[1; 64]);
    early.extend_from_slice(&[0xff, 0xd9]);
    assert_eq!(err(&early), "bad jpeg: image data ends before the last pixel");
    // Header damage.
    assert_eq!(err(&base[..s + 6]), "bad jpeg: truncated header");
    assert_eq!(err(&base[..s]), "bad jpeg: truncated header");
    assert_eq!(err(&[0xff, 0xd8, 0xff, 0xd9]), "bad jpeg: no frame header (SOF) found");
    let mut two = patched(s + 9, 2);
    two[s + 3] = 8 + 3 * 2;
    assert_eq!(err(&two), "unsupported jpeg: 2 colour components (only 1 or 3)");
}

#[test]
fn m1b_jpeg_decode_matches_header() {
    for (file, nf) in [("s61_q90_444.jpg", 3), ("s61_gray.jpg", 1), ("s61_q90_prog.jpg", 3), ("ff_mjpeg_420.jpg", 3)] {
        let bytes = input(file);
        let h = peek_header(&bytes).unwrap();
        assert_eq!((h.format, h.width, h.height, h.channels, h.alpha), (Format::Jpeg, 61, 37, nf, false), "{file}");
        // Progressive and non-interleaved scans keep every coefficient: 2 bytes per sample.
        assert_eq!(h.scratch_bytes, 2 * u64::from(nf) * (61 + 31) * (37 + 31) + (1 << 20), "{file}");
        let img = decode_with_header(&bytes, &h).unwrap();
        assert_eq!((img.width(), img.height()), (61, 37));
    }
    // A header that does not match the file is refused, never trusted.
    let bytes = input("s61_q90_444.jpg");
    let mut h = peek_header(&bytes).unwrap();
    h.width = 60;
    assert_eq!(decode_with_header(&bytes, &h).unwrap_err(), "bad jpeg: frame header differs from the first SOF");
    let mut h = peek_header(&bytes).unwrap();
    h.channels = 1;
    assert_eq!(decode_with_header(&bytes, &h).unwrap_err(), "bad jpeg: frame header differs from the first SOF");
}

#[test]
fn m1b_webp_header_fields() {
    let mib = 1u64 << 20;
    let tables = |n: u64| (300 * n).min(3 << 30);
    // (file, alpha, scratch)
    let lossy = input("ff_lossy.webp");
    let lossy_len = u64::from(u32::from_le_bytes(lossy[16..20].try_into().unwrap()));
    let alpha = input("ff_lossy_alpha.webp");
    let alph_len = u64::from(u32::from_le_bytes(alpha[34..38].try_into().unwrap()));
    assert_eq!(&alpha[30..34], b"ALPH");
    let vp8_at = 38 + alph_len as usize + (alph_len as usize & 1);
    assert_eq!(&alpha[vp8_at..vp8_at + 4], b"VP8 ");
    let alpha_vp8_len = u64::from(u32::from_le_bytes(alpha[vp8_at + 4..vp8_at + 8].try_into().unwrap()));
    let ll = input("ff_lossless_alpha.webp");
    let ll_len = u64::from(u32::from_le_bytes(ll[16..20].try_into().unwrap()));
    let planes = 2 * 64 * 48 + 16 * mib;
    let cases = [
        ("ff_lossy.webp", false, planes + 4 * lossy_len + mib),
        ("ff_lossy_alpha.webp", true, planes + 4 * alpha_vp8_len + 5 * 61 * 37 + tables(alph_len) + mib),
        ("ff_lossless_alpha.webp", true, 5 * 61 * 37 + tables(ll_len) + mib),
    ];
    for (file, a, scratch) in cases {
        let bytes = input(file);
        let h = peek_header(&bytes).unwrap();
        assert_eq!((h.format, h.width, h.height, h.alpha), (Format::Webp, 61, 37, a), "{file}");
        assert_eq!(h.channels, if a { 4 } else { 3 }, "{file}");
        assert_eq!(h.scratch_bytes, scratch, "{file}");
    }
    // The table reservation is capped at 3 GiB.
    assert_eq!(tables(20 << 20), 3 << 30);
}

/// Encodes `data` as a PNG with the given colour type and bit depth (optionally interlaced,
/// optionally with a tRNS chunk).
fn png_bytes(
    w: u32,
    h: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
    trns: Option<&[u8]>,
    palette: Option<&[u8]>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(color);
    enc.set_depth(depth);
    if let Some(p) = palette {
        enc.set_palette(p.to_vec());
    }
    if let Some(t) = trns {
        enc.set_trns(t.to_vec());
    }
    let mut wr = enc.write_header().unwrap();
    wr.write_image_data(data).unwrap();
    wr.finish().unwrap();
    out
}

#[test]
fn m1b_png_decode_in_place() {
    use png::{BitDepth, ColorType};
    let (w, h) = (7u32, 5u32);
    let n = (w * h) as usize;
    let mut rng = Rng::new(0x9e3);
    let bytes: Vec<u8> = (0..n * 8).map(|_| rng.next_u64() as u8).collect();
    let rgba =
        |f: &dyn Fn(usize) -> [u8; 4]| -> Image { Image::from_rgba8(w, h, (0..n).flat_map(f).collect()).unwrap() };
    let b = &bytes;
    // (what, file, expected RGBA computed independently of the decoder)
    let cases: Vec<(&str, Vec<u8>, Image, u8, bool)> = vec![
        (
            "rgb8",
            png_bytes(w, h, ColorType::Rgb, BitDepth::Eight, &b[..n * 3], None, None),
            rgba(&|i| [b[3 * i], b[3 * i + 1], b[3 * i + 2], 255]),
            3,
            false,
        ),
        (
            "grey8",
            png_bytes(w, h, ColorType::Grayscale, BitDepth::Eight, &b[..n], None, None),
            rgba(&|i| [b[i], b[i], b[i], 255]),
            1,
            false,
        ),
        (
            "grey+alpha8",
            png_bytes(w, h, ColorType::GrayscaleAlpha, BitDepth::Eight, &b[..n * 2], None, None),
            rgba(&|i| [b[2 * i], b[2 * i], b[2 * i], b[2 * i + 1]]),
            2,
            true,
        ),
        (
            "rgba16",
            png_bytes(w, h, ColorType::Rgba, BitDepth::Sixteen, &b[..n * 8], None, None),
            rgba(&|i| [b[8 * i], b[8 * i + 2], b[8 * i + 4], b[8 * i + 6]]),
            4,
            true,
        ),
        (
            "rgb16",
            png_bytes(w, h, ColorType::Rgb, BitDepth::Sixteen, &b[..n * 6], None, None),
            rgba(&|i| [b[6 * i], b[6 * i + 2], b[6 * i + 4], 255]),
            3,
            false,
        ),
        (
            "grey16",
            png_bytes(w, h, ColorType::Grayscale, BitDepth::Sixteen, &b[..n * 2], None, None),
            rgba(&|i| [b[2 * i], b[2 * i], b[2 * i], 255]),
            1,
            false,
        ),
        (
            "rgb8+tRNS",
            png_bytes(w, h, ColorType::Rgb, BitDepth::Eight, &[7; 7 * 5 * 3], Some(&[0, 7, 0, 7, 0, 7]), None),
            rgba(&|_| [7, 7, 7, 0]),
            4,
            true,
        ),
        (
            "palette4+tRNS",
            png_bytes(
                w,
                h,
                ColorType::Indexed,
                BitDepth::Four,
                &(0..h).flat_map(|_| [0x01, 0x23, 0x01, 0x20]).collect::<Vec<u8>>(),
                Some(&[255, 128]),
                Some(&[10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120]),
            ),
            rgba(&|i| {
                let pal = [[10, 20, 30, 255], [40, 50, 60, 128], [70, 80, 90, 255], [100, 110, 120, 255]];
                pal[(i % 7) % 4]
            }),
            4,
            true,
        ),
    ];
    for (what, file, want, channels, alpha) in cases {
        let h = peek_header(&file).unwrap();
        let scratch = (1 << 20) + 16 * (8 * u64::from(w) + 1);
        assert_eq!((h.format, h.channels, h.alpha, h.scratch_bytes), (Format::Png, channels, alpha, scratch), "{what}");
        assert_eq!(decode(&file, &Limits::default()).unwrap(), want, "{what}");
    }
    // Interlaced (Adam7) RGB decodes to the same pixels.
    let want = rgba(&|i| [b[3 * i], b[3 * i + 1], b[3 * i + 2], 255]);
    assert_eq!(decode(&adam7_rgb(w, h, &b[..n * 3]), &Limits::default()).unwrap(), want);
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

/// An 8-bit RGB PNG with Adam7 interlacing (the png crate does not write it), filter 0.
fn adam7_rgb(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let passes = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
    let mut raw = Vec::new();
    for (x0, y0, dx, dy) in passes {
        if x0 >= w || y0 >= h {
            continue;
        }
        for y in (y0..h).step_by(dy) {
            raw.push(0);
            for x in (x0..w).step_by(dx) {
                let i = 3 * (y * w + x) as usize;
                raw.extend_from_slice(&rgb[i..i + 3]);
            }
        }
    }
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 1]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(png_chunk(b"IHDR", &ihdr));
    png.extend(png_chunk(b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6)));
    png.extend(png_chunk(b"IEND", &[]));
    png
}

#[test]
fn m1b_codec_fuzz_no_panic() {
    let mut inputs: Vec<(String, Vec<u8>)> = std::fs::read_dir(data_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    inputs.sort();
    for (name, img) in fixtures::all() {
        inputs.push((format!("{name}.png"), encode_png(&img).unwrap()));
    }
    // Mutated headers must not turn into big decodes in a test.
    let limits = Limits { max_pixels: 1 << 16, ..Limits::default() };
    let mut rng = Rng::new(0xc0dec);
    let (mut ok, mut failed) = (0, 0);
    for round in 0..300 {
        for (k, (name, src)) in inputs.iter().enumerate() {
            let mut b = src.clone();
            match rng.below(4) {
                0 => {
                    for _ in 0..1 + rng.below(8) {
                        // Bias flips towards the headers.
                        let span = if rng.below(2) == 0 { b.len().min(64) } else { b.len() };
                        let i = rng.below(span as u32) as usize;
                        b[i] ^= 1 << rng.below(8);
                    }
                }
                1 => b.truncate(rng.below(b.len() as u32) as usize),
                2 => {
                    let (_, other) = &inputs[(k + 1 + round) % inputs.len()];
                    let from = rng.below(other.len() as u32) as usize;
                    let len = (rng.below(64) as usize).min(other.len() - from);
                    let at = rng.below(b.len() as u32) as usize;
                    let end = (at + len).min(b.len());
                    b.splice(at..end, other[from..from + len].iter().copied());
                }
                _ => {
                    let i = rng.below(b.len().min(48) as u32) as usize;
                    b[i] = [0, 0xff, 0x7f, 0x80][rng.below(4) as usize];
                }
            }
            let Ok(h) = peek_header(&b) else {
                failed += 1;
                continue;
            };
            if limits.check_dims(h.width, h.height).is_err() {
                failed += 1;
                continue;
            }
            match decode_with_header(&b, &h) {
                Ok(img) => {
                    ok += 1;
                    assert_eq!((img.width(), img.height()), (h.width, h.height), "{name} round {round}");
                    let px = img.as_rgba8().as_chunks::<4>().0;
                    if !h.alpha {
                        assert!(px.iter().all(|p| p[3] == 255), "{name} round {round}: no alpha must be opaque");
                    }
                    if h.channels <= 2 {
                        assert!(px.iter().all(|p| p[0] == p[1] && p[1] == p[2]), "{name} round {round}: grey");
                    }
                }
                Err(e) => {
                    failed += 1;
                    assert!(!e.is_empty() && e.len() < 200, "{name} round {round}: {e:?}");
                }
            }
        }
    }
    assert!(ok > 300 && failed > 300, "the mutations should hit both paths: {ok} ok, {failed} failed");
}
