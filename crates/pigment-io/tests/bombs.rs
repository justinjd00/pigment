//! Decompression bombs and oversized inputs are refused before big allocations.

use pigment_core::{Image, Limits};
use pigment_io::{Sandbox, decode, decode_png, encode_png, load};
use std::path::PathBuf;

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

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(&body).to_be_bytes());
    out
}

fn png_with_ihdr(w: u32, h: u32) -> Vec<u8> {
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&[0; 64], 6)));
    png.extend(chunk(b"IEND", &[]));
    png
}

#[test]
fn bomb_png_huge_ihdr() {
    let e = decode(&png_with_ihdr(100_000, 100_000), &Limits::default()).unwrap_err();
    assert!(e.contains("limit max_side"), "{e}");
    let e = decode(&png_with_ihdr(30_000, 30_000), &Limits::default()).unwrap_err();
    assert!(e.contains("limit max_pixels"), "{e}");
}

#[test]
fn bomb_png_ztxt() {
    // A 1x1 image carrying a zTXt chunk that would inflate to 64 MiB.
    let small = encode_png(&Image::filled(1, 1, [1, 2, 3, 255])).unwrap();
    let mut payload = b"Comment\0\0".to_vec();
    payload.extend(miniz_oxide::deflate::compress_to_vec_zlib(&vec![b'a'; 64 << 20], 9));
    let at = 8 + 25; // after signature + IHDR chunk
    let mut png = small[..at].to_vec();
    png.extend(chunk(b"zTXt", &payload));
    png.extend_from_slice(&small[at..]);
    let start = std::time::Instant::now();
    let img = decode_png(&png, &Limits::default()).unwrap();
    assert_eq!(img.pixel(0, 0), [1, 2, 3, 255]);
    assert!(start.elapsed().as_secs() < 2, "zTXt must be skipped, not inflated");
}

#[test]
fn bomb_file_too_large() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("bomb_file");
    std::fs::create_dir_all(&dir).unwrap();
    let png = encode_png(&Image::filled(32, 32, [9; 4])).unwrap();
    std::fs::write(dir.join("a.png"), &png).unwrap();
    let sb = Sandbox::new(&[&dir]).unwrap();
    let tight = Limits { max_file_bytes: png.len() as u64 - 1, ..Limits::default() };
    let e = load(&sb, "a.png", &tight).unwrap_err();
    assert!(e.contains("limit max_file_bytes"), "{e}");
    assert!(load(&sb, "a.png", &Limits::default()).is_ok());
}

#[test]
fn truncated_and_garbage_inputs_error_cleanly() {
    let png = encode_png(&Image::filled(8, 8, [9; 4])).unwrap();
    for cut in [0, 7, 8, 20, 33, 45] {
        assert!(decode(&png[..cut], &Limits::default()).is_err(), "cut at {cut}");
    }
    assert!(decode(b"GIF89a....", &Limits::default()).unwrap_err().contains("unsupported format"));
}
