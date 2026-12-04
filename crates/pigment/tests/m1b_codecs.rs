//! M1b: `load` and `save` for PNG, JPEG and WebP inside an eval: budget reservations,
//! save rules, the lossy note in the report.

use pigment::{ErrorKind, Image, Limits, Sandbox, eval};
use pigment_core::fixtures;
use pigment_io::{Format, encode_png, encode_scratch, peek_header};
use std::fs;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn data(name: &str) -> Vec<u8> {
    fs::read(repo().join("crates/pigment-io/tests/data").join(name)).unwrap()
}

/// A fresh root holding the fixtures and the committed codec inputs.
fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1b_codecs").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    for (n, _) in fixtures::all() {
        fs::copy(repo().join(format!("tests/fixtures/{n}.png")), r.join(format!("{n}.png"))).unwrap();
    }
    for e in fs::read_dir(repo().join("crates/pigment-io/tests/data")).unwrap() {
        let p = e.unwrap().path();
        fs::copy(&p, r.join(p.file_name().unwrap())).unwrap();
    }
    r
}

fn run_with(root: &Path, script: &str, limits: &Limits) -> Result<pigment::Report, pigment::Error> {
    eval(script, &Sandbox::new(&[root]).unwrap(), limits)
}

fn run(root: &Path, script: &str) -> Result<pigment::Report, pigment::Error> {
    run_with(root, script, &Limits::default())
}

fn bless() -> bool {
    std::env::var_os("PIGMENT_BLESS").is_some()
}

fn golden(name: &str, actual: &[u8]) {
    let p = repo().join("tests/golden").join(name);
    if bless() {
        fs::write(&p, actual).unwrap();
    }
    assert!(fs::read(&p).unwrap() == actual, "{name} differs from the golden file (PIGMENT_BLESS=1 to update)");
}

const BUDGET: &str = "(limit max_eval_bytes)";
const ANIMATED: &str = "unsupported webp: animated; only still images are supported";

/// A bit writer for VP8L: values LSB first, Huffman codes MSB first.
struct Bits {
    out: Vec<u8>,
    n: usize,
}

impl Bits {
    fn put(&mut self, bit: u32) {
        if self.n.is_multiple_of(8) {
            self.out.push(0);
        }
        *self.out.last_mut().unwrap() |= (bit as u8 & 1) << (self.n % 8);
        self.n += 1;
    }

    fn w(&mut self, v: u32, n: u32) {
        (0..n).for_each(|i| self.put(v >> i));
    }

    fn code(&mut self, c: u32, n: u32) {
        (0..n).rev().for_each(|i| self.put(c >> i));
    }
}

/// A 1x1 lossless WebP whose meta-Huffman image selects group `groups - 1`, with `groups`
/// groups of 5 codes, each a complete code with lengths 1..=10: image-webp builds a lookup
/// table per code, so the tables grow with the group count, not with the image size.
fn vp8l_groups(groups: u32) -> Vec<u8> {
    // Code-length code: symbols 1..=6 get 3 bits, 7..=10 get 4 bits (complete).
    const ORDER: [u32; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let clc_len = |s: u32| match s {
        1..=6 => 3,
        7..=10 => 4,
        _ => 0,
    };
    // Canonical codes for the code-length alphabet.
    let mut syms: Vec<(u32, u32)> = (0..19).filter(|&s| clc_len(s) > 0).map(|s| (clc_len(s), s)).collect();
    syms.sort();
    let mut canon = [(0u32, 0u32); 19];
    let (mut code, mut prev) = (0u32, 0u32);
    for (l, s) in syms {
        code <<= l - prev;
        prev = l;
        canon[s as usize] = (code, l);
        code += 1;
    }
    let mut b = Bits { out: Vec::new(), n: 0 };
    b.w(0x2f, 8);
    b.w(0, 14);
    b.w(0, 14);
    b.w(0, 1);
    b.w(0, 3); // 1x1, no alpha, version 0
    b.w(0, 1); // no transforms
    b.w(0, 1); // no colour cache
    b.w(1, 1);
    b.w(0, 3); // meta-Huffman image, 4x4 blocks
    // The entropy image (1x1): no colour cache, five single-symbol codes giving the group.
    b.w(0, 1);
    let g = groups - 1;
    for sym in [g & 0xff, g >> 8, 0, 0, 0] {
        b.w(1, 1);
        b.w(0, 1);
        if sym < 2 {
            b.w(0, 1);
            b.w(sym, 1);
        } else {
            b.w(1, 1);
            b.w(sym, 8);
        }
    }
    let target = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 10];
    for _ in 0..groups * 5 {
        b.w(0, 1); // normal code
        b.w(14 - 4, 4);
        for s in &ORDER[..14] {
            b.w(clc_len(*s), 3);
        }
        b.w(1, 1);
        b.w(1, 3);
        b.w(target.len() as u32 - 2, 4); // max_symbol = 11
        for l in target {
            let (c, n) = canon[l as usize];
            b.code(c, n);
        }
    }
    b.w(0, 32);
    b.w(0, 32);
    let mut payload = b.out;
    let len = payload.len() as u32;
    if len % 2 == 1 {
        payload.push(0);
    }
    let mut f = b"RIFF".to_vec();
    f.extend_from_slice(&(4 + 8 + payload.len() as u32).to_le_bytes());
    f.extend_from_slice(b"WEBPVP8L");
    f.extend_from_slice(&len.to_le_bytes());
    f.extend_from_slice(&payload);
    f
}

#[test]
fn bomb_webp_vp8l_huffman_groups() {
    let r = root("groups");
    // The generator reproduces the committed 256-group file byte for byte.
    assert!(vp8l_groups(256) == data("vp8l_groups_256.webp"), "generator differs from the committed file");
    let rep = run(&r, "load(\"vp8l_groups_256.webp\") | save(\"g.png\")").unwrap();
    assert_eq!(rep.lines, ["l1 load vp8l_groups_256.webp 1x1", "wrote g.png 1x1"]);
    golden("m1b_vp8l_groups_256.png", &fs::read(r.join("g.png")).unwrap());
    // 65536 groups: a 3.8 MB file whose tables would take about 689 MB. The reservation
    // (300 bytes per chunk byte) refuses it under a 512 MiB budget before decoding.
    let big = vp8l_groups(65536);
    assert!(big.len() > 3_000_000 && big.len() < 4_000_000, "{}", big.len());
    fs::write(r.join("g65536.webp"), &big).unwrap();
    let lim = Limits { max_eval_bytes: 512 << 20, ..Limits::default() };
    let e = run_with(&r, "load(\"g65536.webp\")", &lim).unwrap_err();
    assert!(e.msg.starts_with("load: this eval would hold "), "{e}");
    assert!(e.msg.contains(BUDGET), "{e}");
}

#[test]
fn m1b_animated_webp_rejected() {
    let r = root("animated");
    // libwebp's animation, and a hand-made one (VP8X animation flag, ANIM, two ANMF frames).
    let vp8l = &data("ff_lossless_alpha.webp")[12..];
    let mut anmf = vec![0, 0, 0, 0, 0, 0, 60, 0, 0, 36, 0, 0, 100, 0, 0, 0];
    anmf.extend_from_slice(vp8l);
    let chunk = |fourcc: &[u8], p: &[u8]| {
        let mut c = fourcc.to_vec();
        c.extend_from_slice(&(p.len() as u32).to_le_bytes());
        c.extend_from_slice(p);
        if p.len() % 2 == 1 {
            c.push(0);
        }
        c
    };
    let body = [
        chunk(b"VP8X", &[0x12, 0, 0, 0, 60, 0, 0, 36, 0, 0]),
        chunk(b"ANIM", &[0; 6]),
        chunk(b"ANMF", &anmf),
        chunk(b"ANMF", &anmf),
    ]
    .concat();
    let mut hand = b"RIFF".to_vec();
    hand.extend_from_slice(&(4 + body.len() as u32).to_le_bytes());
    hand.extend_from_slice(b"WEBP");
    hand.extend_from_slice(&body);
    fs::write(r.join("hand.webp"), hand).unwrap();
    for file in ["ff_animated.webp", "hand.webp"] {
        let e = run(&r, &format!("load(\"{file}\") | save(\"o.png\")")).unwrap_err();
        assert_eq!(e.msg, format!("{file}: {ANIMATED}"));
        assert_eq!((e.kind, e.disk_state()), (ErrorKind::Io, "(nothing written)".to_string()));
        assert!(!r.join("o.png").exists());
    }
}

#[test]
fn m1b_load_reserves_scratch() {
    let r = root("load_budget");
    for file in ["lines.png", "s61_q90_444.jpg", "s61_q90_prog.jpg", "ff_lossy_alpha.webp", "ff_lossless_alpha.webp"] {
        let bytes = fs::read(r.join(file)).unwrap();
        let h = peek_header(&bytes).unwrap();
        let need = 4 * u64::from(h.width) * u64::from(h.height) + h.scratch_bytes + bytes.len() as u64;
        let script = format!("load(\"{file}\")");
        let e = run_with(&r, &script, &Limits { max_eval_bytes: need - 1, ..Limits::default() }).unwrap_err();
        assert!(e.msg.starts_with(&format!("load: this eval would hold {need} bytes")), "{file}: {e}");
        assert!(e.msg.contains(BUDGET), "{file}: {e}");
        let rep = run_with(&r, &script, &Limits { max_eval_bytes: need, ..Limits::default() }).unwrap();
        assert_eq!(rep.lines, [format!("l1 load {file} {}x{}", h.width, h.height)]);
    }
}

#[test]
fn m1b_save_reserves_before_encode() {
    let r = root("save_budget");
    let px = 96 * 96;
    for (out, f) in [("o.png", Format::Png), ("o.jpg", Format::Jpeg), ("o.webp", Format::Webp)] {
        let need = 4 * px + encode_scratch(f, 96, 96);
        let script = format!("img = load(\"lines.png\")\nimg | save(\"{out}\")");
        let e = run_with(&r, &script, &Limits { max_eval_bytes: need - 1, ..Limits::default() }).unwrap_err();
        assert!(e.to_string().starts_with(&format!("error l2 c7: save: this eval would hold {need} bytes")), "{e}");
        assert_eq!(e.disk_state(), "(nothing written)");
        assert!(!r.join(out).exists());
        run_with(&r, &script, &Limits { max_eval_bytes: need, ..Limits::default() }).unwrap();
        assert!(r.join(out).exists());
    }
    // The bounds themselves (decision 14, with the JPEG cap at 6 B/px + 64 KiB; M1b review:
    // PNG 17 B/px, JPEG twice the cap for the shrink of the output buffer).
    let mib = 1 << 20;
    assert_eq!(encode_scratch(Format::Png, 100, 10), 17 * 1000 + mib);
    assert_eq!(encode_scratch(Format::Jpeg, 100, 10), 2 * (6 * 1000 + 64 * 1024) + mib);
    assert_eq!(encode_scratch(Format::Webp, 100, 10), 16 * 1000 + mib);
}

/// Writes `img` as `name` into `r`.
fn put(r: &Path, name: &str, img: &Image) {
    fs::write(r.join(name), encode_png(img).unwrap()).unwrap();
}

#[test]
fn m1b_save_jpeg_alpha_error() {
    let r = root("jpeg_alpha");
    let mut img = Image::filled(10, 10, [9, 9, 9, 255]);
    img.set_pixel(3, 4, [9, 9, 9, 254]);
    put(&r, "one.png", &img);
    let e = run(&r, "load(\"one.png\") | save(\"o.jpg\")").unwrap_err();
    assert_eq!(
        format!("{e}\n{}", e.disk_state()),
        "error l1 c24: o.jpg: JPEG has no alpha, but 1 px are not opaque in 3,4,1,1: 3,4; save as .png or .webp\n\
         (nothing written)"
    );
    for (x, y) in [(0, 0), (9, 9), (5, 1), (6, 1), (7, 1), (8, 1), (9, 1), (0, 2), (1, 2)] {
        img.set_pixel(x, y, [0, 0, 0, 0]);
    }
    put(&r, "many.png", &img);
    let e = run(&r, "load(\"many.png\") | save(\"o.jpeg\")").unwrap_err();
    assert_eq!(
        e.msg,
        "o.jpeg: JPEG has no alpha, but 10 px are not opaque in 0,0,10,10, first 8: 0,0 5,1 6,1 7,1 8,1 9,1 0,2 1,2; \
         save as .png or .webp"
    );
    assert!(!r.join("o.jpg").exists() && !r.join("o.jpeg").exists());
    // Fully opaque saves.
    run(&r, "load(\"gradient.png\") | save(\"o.jpg\")").unwrap();
    assert!(r.join("o.jpg").exists());
}

#[test]
fn m1b_save_quality_rules() {
    let r = root("quality");
    let msg = |s: &str| run(&r, s).unwrap_err().to_string();
    let lossless = "save: quality applies to .jpg/.jpeg only; .png and .webp are lossless";
    assert_eq!(msg("load(\"lines.png\") | save(\"o.png\", quality=90)"), format!("error l1 c43: {lossless}"));
    assert_eq!(msg("load(\"lines.png\") | save(\"o.webp\", 90)"), format!("error l1 c36: {lossless}"));
    for q in ["0", "101", "-1", "4294967296"] {
        assert_eq!(
            msg(&format!("load(\"lines.png\") | save(\"o.jpg\", quality={q})")),
            format!("error l1 c43: save: quality must be 1..100, got {q}")
        );
    }
    assert_eq!(
        msg("load(\"lines.png\") | save(\"o.jpg\", quality=\"high\")"),
        "error l1 c43: save: quality must be int, got string"
    );
    assert_eq!(
        msg("load(\"lines.png\") | save(\"o.gif\")"),
        "error l1 c26: o.gif: unsupported output extension '.gif' (supported: .png, .jpg, .jpeg, .webp)"
    );
    assert_eq!(
        msg("load(\"lines.png\") | save(\"o\")"),
        "error l1 c26: o: unsupported output extension '.' (supported: .png, .jpg, .jpeg, .webp)"
    );
    // The default is q90; the bytes are exactly the encoder's golden output for this fixture.
    run(&r, "load(\"lines.png\") | save(\"d.jpg\")").unwrap();
    assert!(fs::read(r.join("d.jpg")).unwrap() == fs::read(repo().join("tests/golden/det_enc_lines_q90.jpg")).unwrap());
    run(&r, "load(\"lines.png\") | save(\"h.JPEG\", quality=50)").unwrap();
    assert!(
        fs::read(r.join("h.JPEG")).unwrap() == fs::read(repo().join("tests/golden/det_enc_lines_q50.jpg")).unwrap()
    );
    run(&r, "load(\"lines.png\") | save(\"e.jpg\", 1)\nload(\"lines.png\") | save(\"f.jpg\", 100)").unwrap();
    // A 1x1 JPEG (about 630 bytes of headers and tables) fits the output cap.
    let rep = run(&r, "load(\"lines.png\") | crop(0, 0, 1, 1) | save(\"t.jpg\", quality=100)").unwrap();
    assert_eq!(rep.lines[2], "wrote t.jpg 1x1 jpeg q100 4:4:4 (lossy: file pixels differ from the checked image)");
    assert!(fs::metadata(r.join("t.jpg")).unwrap().len() > 600);
}

#[test]
fn m1b_webp_save_over_16384() {
    let r = root("webp_wide");
    put(&r, "wide.png", &Image::filled(16385, 1, [1, 2, 3, 255]));
    let e = run(&r, "load(\"wide.png\") | save(\"o.webp\")").unwrap_err();
    assert_eq!(e.msg, "o.webp: webp stores at most 16384 px per side; image is 16385x1");
    assert!(!r.join("o.webp").exists());
    run(&r, "load(\"wide.png\") | crop(0, 0, 16384, 1) | save(\"o.webp\")").unwrap();
}

#[test]
fn m1b_save_lossy_note_report() {
    let r = root("note");
    let rep = run(
        &r,
        "page = load(\"lines.png\")\npage | save(\"out/a.jpg\")\npage | save(\"out/b.png\")\n\
         page | save(\"out/c.webp\")\npage | save(\"out/d.jpg\", quality=75)",
    )
    .unwrap();
    assert_eq!(
        rep.to_string(),
        "ok\n l1 load lines.png 96x96\n \
         wrote out/a.jpg 96x96 jpeg q90 4:4:4 (lossy: file pixels differ from the checked image)\n \
         wrote out/b.png 96x96\n wrote out/c.webp 96x96\n \
         wrote out/d.jpg 96x96 jpeg q75 4:4:4 (lossy: file pixels differ from the checked image)\n"
    );
    assert_eq!(rep.written, ["out/a.jpg", "out/b.png", "out/c.webp", "out/d.jpg"]);
    // Every written file loads back at the saved size; PNG and WebP are exact.
    let rep = run(
        &r,
        "a = load(\"out/a.jpg\")\nb = load(\"out/b.png\")\nc = load(\"out/c.webp\")\n\
         b | check(changed_max(0), base=c)",
    )
    .unwrap();
    assert_eq!(rep.lines[0], "l1 load out/a.jpg 96x96");
}

// M1b review, group 1 (codecs and memory limits).

#[test]
fn load_reserves_the_file_before_reading_it() {
    // The file used to be read whole before the first budget check: a 3 MB file under a
    // 1 MB budget was allocated, then refused. Now its length is reserved first, so a file
    // that is not even an image gets the budget error, not the format error.
    let r = root("load_file_first");
    fs::write(r.join("big.bin"), vec![0x42; 3_000_000]).unwrap();
    let lim = Limits { max_eval_bytes: 1_000_000, ..Limits::default() };
    let e = run_with(&r, "load(\"big.bin\")", &lim).unwrap_err();
    assert!(e.msg.starts_with("load: this eval would hold 3000000 bytes"), "{e}");
    assert!(e.msg.contains(BUDGET), "{e}");
    // max_file_bytes still comes first, and a small non-image still names its format.
    let lim = Limits { max_eval_bytes: 1_000_000, max_file_bytes: 2_000_000, ..Limits::default() };
    let e = run_with(&r, "load(\"big.bin\")", &lim).unwrap_err();
    assert_eq!(e.msg, "big.bin: file is 3000000 bytes; max is 2000000 (limit max_file_bytes)");
    fs::write(r.join("small.bin"), [0x42; 100]).unwrap();
    let e = run(&r, "load(\"small.bin\")").unwrap_err();
    assert_eq!(e.msg, "small.bin: unsupported format (supported: png, jpeg, webp)");
}

#[test]
fn webp_lying_chunk_size_is_not_a_budget_error() {
    // A 1 KB WebP whose chunk size field says 2 GiB used to reserve 3 GiB of tables and tell
    // the agent to split its work. The size is clamped to the bytes present.
    let r = root("webp_lying_size");
    for name in ["ff_lossless_alpha.webp", "ff_lossy.webp"] {
        let mut f = data(name);
        f[16..20].copy_from_slice(&0x7fff_fff0u32.to_le_bytes());
        fs::write(r.join("lie.webp"), &f).unwrap();
        let rep = run(&r, "load(\"lie.webp\")").unwrap();
        assert_eq!(rep.lines, ["l1 load lie.webp 61x37"], "{name}");
    }
}

#[test]
fn jpeg_cut_in_scan_then_eoi_loads_known_limit() {
    // Known limit (README, decisions.md): a baseline JPEG cut inside its scan data and closed
    // with EOI loads without error. zune decodes the missing MCUs from zero bits and writes
    // every pixel opaque, so the opaque-pixel guard cannot see it, and zune exposes no signal.
    // Detecting it would need a second entropy decoder. This pins today's pixels, so a change
    // (a fix, or a zune upgrade) shows up here.
    let r = root("jpeg_cut_eoi");
    let base = data("s61_q90_444.jpg");
    let mut i = 2;
    while base[i + 1] != 0xda {
        i += 2 + usize::from(u16::from_be_bytes([base[i + 2], base[i + 3]]));
    }
    let scan = i + 2 + usize::from(u16::from_be_bytes([base[i + 2], base[i + 3]]));
    let mut cut = (scan + base.len()) / 2;
    while base[cut - 1] == 0xff {
        cut -= 1;
    }
    let mut f = base[..cut].to_vec();
    f.extend_from_slice(&[0xff, 0xd9]);
    fs::write(r.join("cut.jpg"), &f).unwrap();
    let rep = run(&r, "load(\"cut.jpg\") | save(\"cut.png\")").unwrap();
    assert_eq!(rep.lines, ["l1 load cut.jpg 61x37", "wrote cut.png 61x37"]);
    golden("m1b_review_jpeg_cut_eoi.png", &fs::read(r.join("cut.png")).unwrap());
    // Cut at the same place without EOI, the file fails.
    fs::write(r.join("cut.jpg"), &base[..cut]).unwrap();
    let e = run(&r, "load(\"cut.jpg\")").unwrap_err();
    assert!(e.msg.starts_with("cut.jpg: bad jpeg: "), "{e}");
}
