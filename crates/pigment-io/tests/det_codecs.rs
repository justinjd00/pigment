//! Determinism spike for the M1b codecs: decoded pixels and encoded bytes are pinned by
//! golden files, so a pass on both CI runners (and in release, `cargo test --release det_`)
//! proves the codecs give the same bytes on Windows and Linux. PIGMENT_BLESS=1 rewrites
//! the goldens.
//!
//! Decode inputs (`tests/data/`, committed as bytes; tests never run an external tool):
//! - `s61_*.jpg`: a 61x37 synthetic image (gradient, 1 px coloured lines, opaque) encoded
//!   by jpeg-encoder 0.7.1: q90 4:4:4, q75 4:2:0, q80 4:2:2 with restart interval 4,
//!   q90 progressive 4:4:4, and q85 greyscale.
//! - `ff_*`: the same image (with its alpha ramp; `s61_opaque.png` is it with alpha
//!   dropped) encoded by ffmpeg 9.0.2 (gyan.dev full build) and its libwebp:
//!   - `ff_mjpeg_420.jpg`: `ffmpeg -i s61.png -pix_fmt yuvj420p -q:v 4 ff_mjpeg_420.jpg`
//!   - `ff_lossy.webp`: `ffmpeg -i s61.png -c:v libwebp -lossless 0 -quality 80 -pix_fmt yuv420p ff_lossy.webp`
//!   - `ff_lossy_alpha.webp`: same with `-pix_fmt yuva420p`
//!   - `ff_lossless_alpha.webp`: `ffmpeg -i s61.png -c:v libwebp -lossless 1 -pix_fmt bgra ff_lossless_alpha.webp`
//!   - `ff_lossless_noalpha.webp`: `ffmpeg -i s61_opaque.png -c:v libwebp -lossless 1 ff_lossless_noalpha.webp`
//!     (`s61_opaque.png`: `ffmpeg -i s61.png -vf format=rgb24 s61_opaque.png`)

use pigment_core::fixtures::{self, Rng};
use pigment_core::{Image, Limits};
use pigment_io::det::{CappedVec, decode_jpeg_raw, decode_webp_raw, encode_jpeg, encode_webp};
use pigment_io::{decode_png, encode_png};
use std::io::Write;
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn input(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data").join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn bless() -> bool {
    std::env::var_os("PIGMENT_BLESS").is_some()
}

fn golden_path(name: &str) -> PathBuf {
    repo().join("tests/golden").join(name)
}

/// Compares bytes with a committed golden file; PIGMENT_BLESS=1 rewrites it instead.
fn golden_bytes(name: &str, actual: &[u8]) {
    let p = golden_path(name);
    if bless() {
        std::fs::write(&p, actual).unwrap();
    }
    let want = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e} (PIGMENT_BLESS=1 to create)", p.display()));
    assert!(want == actual, "{name} differs from the golden file (PIGMENT_BLESS=1 to update)");
}

/// Compares decoded pixels with a committed golden PNG (stored with Pigment's own encoder,
/// compared as pixels); PIGMENT_BLESS=1 rewrites it instead.
fn golden_pixels(name: &str, actual: &Image) {
    let p = golden_path(name);
    if bless() {
        std::fs::write(&p, encode_png(actual).unwrap()).unwrap();
    }
    let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e} (PIGMENT_BLESS=1 to create)", p.display()));
    let want = decode_png(&bytes, &Limits::default()).unwrap();
    assert_eq!(
        (want.width(), want.height()),
        (actual.width(), actual.height()),
        "{name}: size differs from the golden file"
    );
    let diff = want.as_rgba8().iter().zip(actual.as_rgba8()).filter(|(a, b)| a != b).count();
    assert!(diff == 0, "{name}: {diff} channel bytes differ from the golden file (PIGMENT_BLESS=1 to update)");
}

#[test]
fn det_jpeg_decode_golden() {
    // (input, what it covers, component count)
    let cases = [
        ("s61_q90_444.jpg", "baseline 4:4:4", 3),
        ("s61_q75_420.jpg", "baseline 4:2:0", 3),
        ("s61_q80_422_rst.jpg", "baseline 4:2:2, restart markers", 3),
        ("s61_q90_prog.jpg", "progressive 4:4:4", 3),
        ("s61_gray.jpg", "greyscale", 1),
        ("ff_mjpeg_420.jpg", "ffmpeg mjpeg 4:2:0", 3),
    ];
    for (file, what, comps) in cases {
        let (w, h, c, px) = decode_jpeg_raw(&input(file), 61, 37).unwrap_or_else(|e| panic!("{file} ({what}): {e}"));
        assert_eq!((w, h, c), (61, 37, comps), "{file} ({what})");
        assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "{file}: JPEG pixels must be opaque");
        if comps == 1 {
            assert!(px.as_chunks::<4>().0.iter().all(|p| p[0] == p[1] && p[1] == p[2]), "{file}: grey must stay grey");
        }
        let stem = file.trim_end_matches(".jpg");
        golden_pixels(&format!("det_dec_{stem}.png"), &Image::from_rgba8(w, h, px).unwrap());
    }
}

#[test]
fn det_jpeg_decode_respects_max_dims() {
    // The frame is 61x37; a smaller bound must refuse it before decoding.
    assert!(decode_jpeg_raw(&input("s61_q90_444.jpg"), 60, 37).is_err());
    assert!(decode_jpeg_raw(&input("s61_q90_444.jpg"), 61, 36).is_err());
}

#[test]
fn det_webp_decode_golden() {
    // (input, what it covers, has alpha)
    let cases = [
        ("ff_lossy.webp", "lossy (VP8)", false),
        ("ff_lossy_alpha.webp", "lossy + alpha (VP8X, ALPH)", true),
        ("ff_lossless_alpha.webp", "lossless with alpha (VP8L)", true),
        ("ff_lossless_noalpha.webp", "lossless without alpha (VP8L)", false),
    ];
    for (file, what, alpha) in cases {
        let (w, h, a, px) = decode_webp_raw(&input(file)).unwrap_or_else(|e| panic!("{file} ({what}): {e}"));
        assert_eq!((w, h, a), (61, 37, alpha), "{file} ({what})");
        if !alpha {
            assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "{file}: no alpha must decode opaque");
        }
        let stem = file.trim_end_matches(".webp");
        golden_pixels(&format!("det_dec_{stem}.png"), &Image::from_rgba8(w, h, px).unwrap());
    }
}

/// Random RGBA with every fourth pixel fully transparent but with non-zero colour, so a
/// lossless round trip must keep the colour under alpha 0 too.
fn noise(w: u32, h: u32, seed: u64) -> Image {
    let mut rng = Rng::new(seed);
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for i in 0..w * h {
        let [r, g, b, a] = (rng.next_u64() as u32).to_le_bytes();
        px.extend_from_slice(&[r | 1, g, b, if i % 4 == 0 { 0 } else { a }]);
    }
    Image::from_rgba8(w, h, px).unwrap()
}

#[test]
fn det_encode_png_golden() {
    // The M0/M1 fixtures are committed PNGs; the encoder, now writing into a CappedVec,
    // must still produce exactly those bytes.
    for (name, img) in fixtures::all() {
        let committed = std::fs::read(repo().join(format!("tests/fixtures/{name}.png"))).unwrap();
        assert!(encode_png(&img).unwrap() == committed, "{name}.png: PNG bytes changed");
    }
    // Incompressible data and degenerate sizes stay inside the output cap and round-trip.
    for img in [noise(257, 131, 7), noise(1, 1, 1), noise(1, 300, 2), noise(300, 1, 3), noise(1024, 64, 4)] {
        let bytes = encode_png(&img).unwrap_or_else(|e| panic!("{img:?}: {e}"));
        assert_eq!(decode_png(&bytes, &Limits::default()).unwrap(), img);
    }
}

/// The marker codes of a JPEG file's segments up to SOS, then the final marker.
fn markers(jpg: &[u8]) -> Vec<u8> {
    assert_eq!(&jpg[..2], &[0xff, 0xd8], "SOI");
    let mut out = vec![0xd8];
    let mut i = 2;
    loop {
        assert_eq!(jpg[i], 0xff, "marker at {i}");
        let m = jpg[i + 1];
        out.push(m);
        if m == 0xda {
            break;
        }
        i += 2 + usize::from(u16::from_be_bytes([jpg[i + 2], jpg[i + 3]]));
    }
    assert_eq!(&jpg[jpg.len() - 2..], &[0xff, 0xd9], "EOI");
    out.push(0xd9);
    out
}

#[test]
fn det_encode_jpeg_golden() {
    let cap = 6 * 96 * 96 + 64 * 1024;
    for (name, img) in [("lines", fixtures::lines()), ("gradient", fixtures::gradient())] {
        for q in [90u8, 50] {
            let jpg = encode_jpeg(&img, q, cap).unwrap();
            // SOI, APP0 (JFIF), SOF0, 2x DQT, 4x DHT (standard tables), SOS, EOI: no metadata.
            assert_eq!(
                markers(&jpg),
                [0xd8, 0xe0, 0xc0, 0xdb, 0xdb, 0xc4, 0xc4, 0xc4, 0xc4, 0xda, 0xd9],
                "{name} q{q}: marker list"
            );
            // 4:4:4 at every quality: all three components sampled 1x1.
            let sof = jpg.windows(2).position(|m| m == [0xff, 0xc0]).unwrap();
            assert_eq!(jpg[sof + 9], 3, "{name} q{q}: components");
            assert!((0..3).all(|k| jpg[sof + 11 + 3 * k] == 0x11), "{name} q{q}: not 4:4:4");
            // Pigment's own decoder reads it back at the right size.
            let (w, h, c, _) = decode_jpeg_raw(&jpg, img.width(), img.height()).unwrap();
            assert_eq!((w, h, c), (img.width(), img.height(), 3));
            golden_bytes(&format!("det_enc_{name}_q{q}.jpg"), &jpg);
        }
    }
}

#[test]
fn det_encode_webp_lossless_golden() {
    for (name, img) in [("flats", fixtures::flats()), ("noise", noise(37, 23, 11))] {
        let webp = encode_webp(&img).unwrap();
        let (w, h, _, px) = decode_webp_raw(&webp).unwrap();
        assert_eq!((w, h), (img.width(), img.height()), "{name}");
        assert!(px == img.as_rgba8(), "{name}: lossless WebP did not decode to the source RGBA");
        golden_bytes(&format!("det_enc_{name}.webp"), &webp);
    }
    let wide = Image::filled(16385, 1, [0, 0, 0, 255]);
    assert_eq!(encode_webp(&wide).unwrap_err(), "webp stores at most 16384 px per side; image is 16385x1");
}

#[test]
fn capped_vec_refuses_past_bound() {
    let mut v = CappedVec::new(10);
    let capacity = v.capacity();
    assert!(capacity >= 10);
    v.write_all(b"abcdef").unwrap();
    let e = v.write_all(b"ghijk").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(v.as_slice(), b"abcdef", "a refused write must write nothing");
    v.write_all(b"ghij").unwrap();
    assert_eq!(v.as_slice(), b"abcdefghij");
    assert!(v.write_all(b"k").is_err());
    assert!(v.write(&[]).is_ok(), "an empty write at the cap is fine");
    assert_eq!(v.capacity(), capacity, "the buffer never reallocates");
    assert_eq!(v.into_inner(), b"abcdefghij");

    let mut zero = CappedVec::new(0);
    assert!(zero.write_all(b"x").is_err());

    // An encoder hitting the cap gives Pigment's error text, not a library message.
    let e = encode_jpeg(&fixtures::lines(), 90, 1000).unwrap_err();
    assert_eq!(e, "encoded jpeg would exceed 1000 bytes");
}
