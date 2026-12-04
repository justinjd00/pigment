//! The committed fixture PNGs must be exactly what the generator + encoder produce.
//! This also pins PNG encoder output across platforms. Set PIGMENT_BLESS=1 to rewrite.

use pigment_core::{Limits, fixtures};
use std::path::PathBuf;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

#[test]
fn fixtures_regenerate_identically() {
    let bless = std::env::var_os("PIGMENT_BLESS").is_some();
    for (name, img) in fixtures::all() {
        let bytes = pigment_io::encode_png(&img).unwrap();
        let path = fixture_dir().join(format!("{name}.png"));
        if bless {
            std::fs::write(&path, &bytes).unwrap();
        }
        let committed = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(
            committed == bytes,
            "{name}.png differs from the generator output; run with PIGMENT_BLESS=1 if intended"
        );
    }
}

#[test]
fn m0_png_roundtrip_lossless() {
    for (name, img) in fixtures::all() {
        let bytes = pigment_io::encode_png(&img).unwrap();
        let back = pigment_io::decode_png(&bytes, &Limits::default()).unwrap();
        assert_eq!(back, img, "{name}");
    }
}
