//! M1b kernels inside an eval: goldens, report lines, argument rules, budget reservations,
//! and threads never changing bytes, reports or budget verdicts.

use pigment::{Image, Limits, Sandbox, eval};
use pigment_core::fixtures::{self, Rng};
use pigment_core::kernel::tables::{curves_lut, levels_lut};
use pigment_io::encode_png;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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

/// A fresh root holding the fixtures and `big.png`.
fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1b_kernels").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    for (n, _) in fixtures::all() {
        fs::copy(repo().join(format!("tests/fixtures/{n}.png")), r.join(format!("{n}.png"))).unwrap();
    }
    static BIG: OnceLock<Vec<u8>> = OnceLock::new();
    fs::write(r.join("big.png"), BIG.get_or_init(|| encode_png(&big()).unwrap())).unwrap();
    r
}

/// 1000x524 (about 0.5 MP, 8 bands of 66 rows, last band shorter): smooth colour with
/// noise, alpha 0 in a block, partial alpha in a band, and garbage RGB under alpha 0.
fn big() -> Image {
    let (w, h) = (1000u32, 524u32);
    let mut rng = Rng::new(0xb16);
    let mut img = Image::filled(w, h, [0, 0, 0, 255]);
    for y in 0..h {
        for x in 0..w {
            let n = rng.below(48) as u8;
            let mut p = [(x / 4) as u8 ^ n, (y / 3) as u8, ((x + y) / 6) as u8 ^ (n / 2), 255];
            if (600..700).contains(&x) && (100..300).contains(&y) {
                p[3] = 0;
            } else if (200..260).contains(&y) {
                p[3] = (x % 256) as u8;
            }
            img.set_pixel(x, y, p);
        }
    }
    img
}

/// 64x48 RGBA gradient: colour ramps, alpha ramping down to 0 in the bottom-right corner.
fn rgba_gradient() -> Image {
    let mut img = Image::filled(64, 48, [0; 4]);
    for y in 0..48u32 {
        for x in 0..64u32 {
            let a = 255u32.saturating_sub((x + y).saturating_sub(40) * 4);
            img.set_pixel(x, y, [(x * 4) as u8, (y * 5) as u8, (255 - x * 2) as u8, a as u8]);
        }
    }
    img
}

fn run(r: &std::path::Path, script: &str) -> Result<pigment::Report, pigment::Error> {
    eval(script, &Sandbox::new(&[r]).unwrap(), &Limits::default())
}

fn limits(threads: usize) -> Limits {
    Limits { max_threads: threads, ..Limits::default() }
}

/// Runs `script` in a fresh root; returns the report (or error) text and the bytes of every
/// file named in `outs`.
fn run_t(name: &str, script: &str, lim: &Limits, outs: &[&str]) -> (String, Vec<Vec<u8>>) {
    let r = root(name);
    let text = match eval(script, &Sandbox::new(&[&r]).unwrap(), lim) {
        Ok(rep) => rep.to_string(),
        Err(e) => format!("{e}\n{}", e.disk_state()),
    };
    let files = outs.iter().map(|o| fs::read(r.join(o)).unwrap_or_default()).collect();
    (text, files)
}

/// The report (with every op's changed count and box) is the same at 1, 2 and 16 threads.
/// File bytes per thread count are compared at the kernel level (pigment-core
/// `m1b_threads_kernels_same_bytes`), because encoding nine 0.5 MP PNGs three times takes
/// half a minute in a debug build.
#[test]
fn m1b_threads_1_vs_n_same_bytes() {
    let script = "img = load(\"big.png\")\n\
                  img | palette_map(palette(#000000, #ffffff)) | save(\"pm.png\")\n\
                  img | palette_map(palette(#ff0000, #00ff00, #0000ff), bbox(30, 50, 901, 400))\n\
                  img | resize(w=601)\n\
                  img | resize(1203, 700)\n\
                  img | resize(h=300) | save(\"rs_h.png\")\n\
                  img | blur(150)\n\
                  img | blur(sigma=300, mask=bbox(10, 300, 980, 200))\n\
                  img | sharpen(amount=150, threshold=2)\n\
                  img | sharpen(sigma=200, mask=~bbox(0, 0, 500, 524))\n\
                  img | levels(20, 235, gamma=150)\n\
                  img | levels(gamma=80, out_lo=255, out_hi=0, mask=bbox(30, 50, 901, 400))";
    let outs = ["pm.png", "rs_h.png"];
    let (want, want_files) = run_t("threads_1", script, &limits(1), &outs);
    assert!(want.starts_with("ok\n"), "{want}");
    assert!(want_files.iter().all(|f| !f.is_empty()), "an output is missing");
    for t in [2, 16] {
        let (got, got_files) = run_t(&format!("threads_{t}"), script, &limits(t), &outs);
        assert_eq!(got, want, "report differs at {t} threads");
        assert!(got_files == want_files, "file bytes differ at {t} threads");
    }
}

#[test]
fn m1b_threads_budget_independent() {
    let r = root("budget_probe");
    let file = fs::metadata(r.join("big.png")).unwrap().len();
    let px = 1000 * 524u64;
    // load: pixels + PNG scratch + file; then palette_map holds the image, the resolved
    // all() mask and reserves the output.
    let need = (4 * px + (1 << 20) + file).max(4 * px + px + 4 * px);
    let script = "img = load(\"big.png\")\nimg | palette_map(palette(#000000, #ffffff))";
    for budget in [need - 1, need] {
        let lim = |t| Limits { max_eval_bytes: budget, ..limits(t) };
        let (one, _) = run_t("budget_1", script, &lim(1), &[]);
        let (many, _) = run_t("budget_16", script, &lim(16), &[]);
        assert_eq!(one, many, "verdict differs at budget {budget}");
        assert_eq!(one.starts_with("ok\n"), budget == need, "{one}");

        assert!(budget == need || one.contains("palette_map: this eval would hold"), "{one}");
    }
    // blur: the image, the resolved all() mask and the kernel's Work (with 16 threads'
    // scratch whatever max_threads is).
    let work = pigment_core::kernel::blur_work(1000, 524, 300).bytes();
    let need = (4 * px + (1 << 20) + file).max(4 * px + px + work);
    let script = "img = load(\"big.png\")\nimg | blur(300)";
    for budget in [need - 1, need] {
        let lim = |t| Limits { max_eval_bytes: budget, ..limits(t) };
        let (one, _) = run_t("budget_1", script, &lim(1), &[]);
        let (many, _) = run_t("budget_16", script, &lim(16), &[]);
        assert_eq!(one, many, "blur verdict differs at budget {budget}");
        assert_eq!(one.starts_with("ok\n"), budget == need, "{one}");
        assert!(budget == need || one.contains("blur: this eval would hold"), "{one}");
    }
}

#[test]
fn m1b_resize_lanczos_golden() {
    let r = root("resize_golden");
    fs::write(r.join("rgba.png"), encode_png(&rgba_gradient()).unwrap()).unwrap();
    let script = "page = load(\"lines.png\")\n\
                  rgba = load(\"rgba.png\")\n\
                  page | resize(37, 41) | save(\"lines_37x41.png\")\n\
                  page | resize(w=211, h=150) | save(\"lines_211x150.png\")\n\
                  rgba | resize(37, 41) | save(\"rgba_37x41.png\")\n\
                  rgba | resize(211, 150) | save(\"rgba_211x150.png\")\n\
                  page | resize(w=48)\n\
                  rgba | resize(h=96)";
    let rep = run(&r, script).unwrap();
    golden("m1b_resize.feedback", rep.to_string().as_bytes());
    for f in ["lines_37x41", "lines_211x150", "rgba_37x41", "rgba_211x150"] {
        golden(&format!("m1b_resize_{f}.png"), &fs::read(r.join(format!("{f}.png"))).unwrap());
    }
    // An opaque red square on transparent stays pure red wherever it is visible.
    let mut sq = Image::filled(40, 40, [0; 4]);
    for y in 10..30 {
        for x in 10..30 {
            sq.set_pixel(x, y, [255, 0, 0, 255]);
        }
    }
    for (w, h) in [(17, 23), (97, 71), (40, 9)] {
        let out = pigment_core::kernel::resize(&sq, w, h, 2, &pigment_core::kernel::resize_work(40, 40, w, h));
        for p in out.as_rgba8().as_chunks::<4>().0 {
            assert!(p[3] == 0 && p[..3] == [0, 0, 0] || p[..3] == [255, 0, 0], "{w}x{h}: {p:?}");
        }
    }
    // A flat image stays flat.
    for c in [[90, 140, 200, 77], [1, 2, 3, 1], [255, 255, 255, 255]] {
        let flat = Image::filled(30, 20, c);
        for (w, h) in [(7, 5), (61, 47), (30, 3)] {
            let out = pigment_core::kernel::resize(&flat, w, h, 1, &pigment_core::kernel::resize_work(30, 20, w, h));
            assert!(out == Image::filled(w, h, c), "{c:?} {w}x{h}");
        }
    }
}

#[test]
fn m1b_resize_identity() {
    let r = root("resize_identity");
    let rep =
        run(&r, "img = load(\"lines.png\")\nimg | resize(96, 96) | save(\"same.png\")\nimg | resize(h=96)").unwrap();
    assert_eq!(
        rep.lines,
        [
            "l1 load lines.png 96x96",
            "l2 resize 96x96 -> 96x96 (same size, unchanged)",
            "l3 resize 96x96 -> 96x96 (same size, unchanged)",
            "wrote same.png 96x96",
        ]
    );
    assert!(fs::read(r.join("same.png")).unwrap() == fs::read(r.join("lines.png")).unwrap());
    // The same image, not a copy: a comparing check sees the pipe's own head.
    let e = run(&r, "img = load(\"lines.png\")\nimg | resize(w=96) | check(changed_max(0))").unwrap_err();
    assert!(e.msg.contains("compares the image with itself"), "{e}");
    // No reservation: the budget the load needs is enough.
    let file = fs::read(r.join("lines.png")).unwrap();
    let scratch = pigment_io::peek_header(&file).unwrap().scratch_bytes;
    let lim = Limits { max_eval_bytes: 4 * 96 * 96 + scratch + file.len() as u64, ..Limits::default() };
    eval("img = load(\"lines.png\")\nimg | resize(96)", &Sandbox::new(&[&r]).unwrap(), &lim).unwrap();
}

#[test]
fn m1b_resize_aspect_bounds() {
    let r = root("resize_aspect");
    fs::write(r.join("tall.png"), encode_png(&Image::filled(1, 32768, [9, 9, 9, 255])).unwrap()).unwrap();
    let msg = |s: &str| run(&r, s).unwrap_err().msg;
    assert_eq!(
        msg("load(\"tall.png\") | resize(w=32768)"),
        "resize: result image is 32768x1073741824; max side is 32768 (limit max_side)"
    );
    assert_eq!(msg("load(\"lines.png\") | resize(w=0)"), "resize: w=0 must be 1..=32768");
    assert_eq!(msg("load(\"lines.png\") | resize(h=32769)"), "resize: h=32769 must be 1..=32768");
    assert_eq!(
        msg("load(\"lines.png\") | resize(9223372036854775807)"),
        "resize: w=9223372036854775807 must be 1..=32768"
    );
    assert_eq!(
        msg("load(\"lines.png\") | resize()"),
        "resize: give w or h (or both); a missing side keeps the aspect ratio"
    );
    // Aspect rounding: half up, never below 1.
    let rep = run(&r, "load(\"tall.png\") | resize(h=3)\nload(\"lines.png\") | resize(w=1)").unwrap();
    assert_eq!(rep.lines[1], "l1 resize 1x32768 -> 1x3");
    assert_eq!(rep.lines[3], "l2 resize 96x96 -> 1x1");
}

#[test]
fn bomb_resize_target() {
    let r = root("resize_bomb");
    let e = run(&r, "load(\"lines.png\") | resize(w=32768, h=32768)").unwrap_err();
    assert_eq!(e.msg, "resize: result image is 32768x32768 = 1073741824 px; max is 100000000 px (limit max_pixels)");
    // The work size itself is computed in u64 without overflow.
    let w = pigment_core::kernel::resize_work(32768, 32768, 32768, 1);
    assert!(w.bytes() > 8 * 32768);
}

/// 16x4 opaque: black left half, white right half.
fn step() -> Image {
    let mut img = Image::filled(16, 4, [0, 0, 0, 255]);
    for y in 0..4 {
        for x in 8..16 {
            img.set_pixel(x, y, [255, 255, 255, 255]);
        }
    }
    img
}

#[test]
fn m1b_blur_integer_golden() {
    let r = root("blur_golden");
    fs::write(r.join("step.png"), encode_png(&step()).unwrap()).unwrap();
    let script = "page = load(\"lines.png\")\n\
                  flats = load(\"flats.png\")\n\
                  step = load(\"step.png\")\n\
                  page | blur(150) | save(\"lines_blur150.png\")\n\
                  flats | blur(sigma=150) | save(\"flats_blur150.png\")\n\
                  step | blur(30) | save(\"step_blur30.png\")";
    let rep = run(&r, script).unwrap();
    golden("m1b_blur.feedback", rep.to_string().as_bytes());
    for f in ["lines_blur150", "flats_blur150", "step_blur30"] {
        golden(&format!("m1b_{f}.png"), &fs::read(r.join(format!("{f}.png"))).unwrap());
    }
    // sigma 0.30 px on the step changes exactly the two columns at the edge, by one level.
    assert_eq!(rep.lines[5], "l6 blur sigma=30 (0.30 px): 8 px changed in 7,0,2,4");
    let out = pigment_io::decode(&fs::read(r.join("step_blur30.png")).unwrap(), &Limits::default()).unwrap();
    assert_eq!((out.pixel(7, 2), out.pixel(8, 2)), ([1, 1, 1, 255], [254, 254, 254, 255]));
}

#[test]
fn m1b_masked_ops_unchanged_outside() {
    let r = root("masked");
    let script = "page = load(\"lines.png\")\n\
                  m = lines(page) & bbox(28, 30, 40, 40)\n\
                  page | blur(200, bbox(20, 20, 40, 40)) | check(unchanged_outside(bbox(20, 20, 40, 40)))\n\
                  page | blur(400, m) | check(unchanged_outside(m))\n\
                  page | sharpen(amount=300, mask=m) | check(unchanged_outside(m))\n\
                  page | sharpen(400, 150, 0, ~m) | check(unchanged_outside(~m))\n\
                  flats = load(\"flats.png\")\n\
                  page | levels(gamma=150, mask=m) | check(unchanged_outside(m))\n\
                  page | curves(0,0, 128,60, 255,255, mask=~m) | check(unchanged_outside(~m))\n\
                  page | composite(flats, -10, 5, opacity=60, mask=m) | check(unchanged_outside(m))";
    let rep = run(&r, script).unwrap();
    let lines: Vec<&str> = rep.lines.iter().map(String::as_str).collect();
    assert!(lines[2].starts_with("l3 blur bbox(20, 20, 40, 40) sigma=200 (2.00 px): "), "{lines:?}");
    assert!(lines[4].starts_with("l4 blur m sigma=400 (4.00 px): "), "{lines:?}");
    assert!(lines[6].starts_with("l5 sharpen m amount=300 sigma=100 (1.00 px): "), "{lines:?}");
    assert!(lines[8].starts_with("l6 sharpen ~m amount=400 sigma=150 (1.50 px): "), "{lines:?}");
    assert!(lines[11].starts_with("l8 levels m gamma=150: "), "{lines:?}");
    assert!(lines[13].starts_with("l9 curves ~m 0,0 128,60 255,255: "), "{lines:?}");
    assert!(lines[15].starts_with("l10 composite flats at -10,5 opacity=60 mask=m: "), "{lines:?}");
    assert!(lines[11..].iter().all(|l| !l.contains(": 0 px changed")), "{lines:?}");
    assert_eq!(lines.iter().filter(|l| l.contains("check ok: unchanged_outside")).count(), 7, "{lines:?}");
}

#[test]
fn m1b_blur_sharpen_report_lines() {
    let r = root("report_lines");
    let rep = run(
        &r,
        "page = load(\"lines.png\")\n\
         page | sharpen()\n\
         page | sharpen(amount=150)\n\
         page | sharpen(sigma=2000, threshold=3)\n\
         page | blur(2000)",
    )
    .unwrap();
    let detail: Vec<&str> = rep.lines[1..].iter().map(|l| l.split(':').next().unwrap()).collect();
    assert_eq!(
        detail,
        [
            "l2 sharpen sigma=100 (1.00 px)",
            "l3 sharpen amount=150 sigma=100 (1.00 px)",
            "l4 sharpen sigma=2000 (20.00 px) threshold=3",
            "l5 blur sigma=2000 (20.00 px)",
        ]
    );
    // Argument ranges and mask sizes.
    let msg = |s: &str| run(&r, &format!("page = load(\"lines.png\")\n{s}")).unwrap_err().msg;
    assert_eq!(msg("page | blur(2001)"), "blur: sigma=2001 must be 30..=2000");
    assert_eq!(msg("page | blur(-1)"), "blur: sigma=-1 must be 30..=2000");
    assert_eq!(msg("page | sharpen(1001)"), "sharpen: amount=1001 must be 0..=1000");
    assert_eq!(msg("page | sharpen(-1)"), "sharpen: amount=-1 must be 0..=1000");
    assert_eq!(msg("page | sharpen(threshold=256)"), "sharpen: threshold=256 must be 0..=255");
    assert_eq!(msg("page | blur()"), "blur: missing argument 'sigma'; usage: blur(img, sigma, [mask])");
    assert_eq!(
        msg("page | blur(150, bbox(0, 0, 97, 1))"),
        "blur: bbox 0,0,97,1 is outside the 96x96 image (valid: x+w<=96, y+h<=96, w,h>=1)"
    );
    assert_eq!(msg("page | blur(150, all(crop(page, 0, 0, 2, 2)))"), "blur: mask is 2x2 but the image is 96x96");
}

#[test]
fn m1b_fraction_teaching_errors() {
    let r = root("teach");
    let msg = |s: &str| run(&r, &format!("page = load(\"lines.png\")\n{s}")).unwrap_err().msg;
    assert_eq!(
        msg("page | blur(20)"),
        "blur: sigma=20 is 0.20 px, too small to change an 8-bit image; sigma is in hundredths of a pixel \
         (sigma=150 is 1.5 px)"
    );
    assert_eq!(
        msg("page | sharpen(sigma=2)"),
        "sharpen: sigma=2 is 0.02 px, too small to change an 8-bit image; sigma is in hundredths of a pixel \
         (sigma=150 is 1.5 px)"
    );
    // The lexer: a decimal is an error that teaches the x100 rule, at the number.
    let teach = "decimals are not supported; fractional parameters are in hundredths or percent (gamma=80 is 0.8)";
    for (s, col) in
        [("page | levels(gamma=0.8)", 21), ("page | blur(1.5)", 13), ("page | composite(page, opacity=.5)", 32)]
    {
        let e = run(&r, &format!("page = load(\"lines.png\")\n{s}")).unwrap_err();
        assert_eq!(e.to_string(), format!("error l2 c{col}: {teach}"), "{s}");
    }
    assert_eq!(
        msg("page | levels(gamma=1)"),
        "levels: gamma=1 is 0.01; gamma is in hundredths (gamma=80 is 0.8) and must be 10..=1000"
    );
}

/// 256x4: row 0 opaque with R = x, G = 255 - x, B = x; row 1 alpha 128; row 2 alpha 0 with
/// garbage RGB; row 3 alpha 1.
fn ramp() -> Image {
    let mut img = Image::filled(256, 4, [0; 4]);
    for x in 0..256u32 {
        let v = x as u8;
        img.set_pixel(x, 0, [v, 255 - v, v, 255]);
        img.set_pixel(x, 1, [v, 255 - v, v.wrapping_mul(7), 128]);
        img.set_pixel(x, 2, [v, v ^ 0x5a, 200, 0]);
        img.set_pixel(x, 3, [v, v, v, 1]);
    }
    img
}

fn decode_file(r: &Path, f: &str) -> Image {
    pigment_io::decode(&fs::read(r.join(f)).unwrap(), &Limits::default()).unwrap()
}

/// Every colour channel of every visible pixel went through `lut`; alpha and alpha-0 pixels
/// are unchanged.
fn assert_lut_applied(src: &Image, out: &Image, lut: &[u8; 256], what: &str) {
    for y in 0..src.height() {
        for x in 0..src.width() {
            let s = src.pixel(x, y);
            let want = if s[3] == 0 { s } else { [lut[s[0] as usize], lut[s[1] as usize], lut[s[2] as usize], s[3]] };
            assert_eq!(out.pixel(x, y), want, "{what} at {x},{y}");
        }
    }
}

fn lut_text(l: &[u8]) -> String {
    l.chunks(32).map(|c| c.iter().map(u8::to_string).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n  ")
}

/// levels through the whole op: the LUT read back from the saved file, for each case, is a
/// golden; alpha and alpha-0 pixels are untouched; end points are exact.
#[test]
fn m1b_levels_lut_golden() {
    let r = root("levels_golden");
    fs::write(r.join("ramp.png"), encode_png(&ramp()).unwrap()).unwrap();
    let cases = [
        ("identity", "levels()", (0, 255, 100, 0, 255)),
        ("clip", "levels(20, 235)", (20, 235, 100, 0, 255)),
        ("gamma80", "levels(gamma=80)", (0, 255, 80, 0, 255)),
        ("gamma220", "levels(gamma=220)", (0, 255, 220, 0, 255)),
        ("mixed", "levels(10, 240, 150, 30, 220)", (10, 240, 150, 30, 220)),
        ("invert", "levels(out_lo=255, out_hi=0)", (0, 255, 100, 255, 0)),
        ("narrow", "levels(in_lo=99, in_hi=100)", (99, 100, 100, 0, 255)),
    ];
    let mut script = String::from("r = load(\"ramp.png\")\n");
    for (name, call, _) in &cases {
        script += &format!("r | {call} | save(\"{name}.png\")\n");
    }
    let rep = run(&r, &script).unwrap();
    let mut text = rep.to_string();
    let src = ramp();
    for (name, call, (lo, hi, g, olo, ohi)) in cases {
        let out = decode_file(&r, &format!("{name}.png"));
        let lut = levels_lut(lo, hi, g, olo, ohi);
        assert_lut_applied(&src, &out, &lut, name);
        // End points: everything up to in_lo maps to out_lo, everything from in_hi to out_hi.
        assert!(lut[..=lo as usize].iter().all(|&v| v == olo), "{name}");
        assert!(lut[hi as usize..].iter().all(|&v| v == ohi), "{name}");
        let got: Vec<u8> = (0..256).map(|x| out.pixel(x, 0)[0]).collect();
        text += &format!("\n{call}\n  {}\n", lut_text(&got));
    }
    golden("m1b_levels.txt", text.as_bytes());
    assert_eq!(rep.lines[1], "l2 levels: 0 px changed");
    assert!(fs::read(r.join("identity.png")).unwrap() == fs::read(r.join("ramp.png")).unwrap());
    assert!(levels_lut(0, 255, 100, 255, 0).iter().enumerate().all(|(v, &o)| o == 255 - v as u8));
    assert!(rep.lines[2].starts_with("l3 levels in_lo=20 in_hi=235: "), "{:?}", rep.lines);
    assert!(
        rep.lines[5].starts_with("l6 levels in_lo=10 in_hi=240 gamma=150 out_lo=30 out_hi=220: "),
        "{:?}",
        rep.lines
    );

    let msg = |s: &str| run(&r, &format!("r = load(\"ramp.png\")\n{s}")).unwrap_err().to_string();
    assert_eq!(msg("r | levels(200, 100)"), "error l2 c12: levels: in_lo=200 must be < in_hi=100");
    assert_eq!(msg("r | levels(in_hi=7, in_lo=7)"), "error l2 c27: levels: in_lo=7 must be < in_hi=7");
    assert_eq!(msg("r | levels(gamma=1001)"), "error l2 c18: levels: gamma=1001 must be 10..=1000");
    assert_eq!(msg("r | levels(out_hi=256)"), "error l2 c19: levels: out_hi=256 must be 0..=255");
    assert_eq!(msg("r | levels(in_lo=-1)"), "error l2 c18: levels: in_lo=-1 must be 0..=255");
}

/// curves through the whole op: seeded point sets hit every point, stay monotone when the
/// points are, never overshoot; argument errors point at the offending argument.
#[test]
fn m1b_curves_monotone_through_points() {
    let r = root("curves");
    fs::write(r.join("ramp.png"), encode_png(&ramp()).unwrap()).unwrap();
    let mut rng = Rng::new(0xc0ffee);
    let mut sets: Vec<(Vec<(u8, u8)>, bool)> = Vec::new();
    while sets.len() < 24 {
        let n = 2 + rng.below(7) as usize;
        let mut xs: Vec<u8> = (0..n).map(|_| rng.below(256) as u8).collect();
        xs.sort_unstable();
        xs.dedup();
        if xs.len() < 2 {
            continue;
        }
        let mut ys: Vec<u8> = (0..xs.len()).map(|_| rng.below(256) as u8).collect();
        let rising = rng.below(2) == 0;
        if rising {
            ys.sort_unstable();
        }
        sets.push((xs.into_iter().zip(ys).collect(), rising));
    }
    let mut script = String::from("r = load(\"ramp.png\")\nr | curves(0,0, 255,255)\n");
    for (i, (pts, _)) in sets.iter().enumerate() {
        let args: Vec<String> = pts.iter().map(|(x, y)| format!("{x},{y}")).collect();
        script += &format!("r | curves({}) | save(\"c{i}.png\")\n", args.join(", "));
    }
    let rep = run(&r, &script).unwrap();
    assert_eq!(rep.lines[1], "l2 curves 0,0 255,255: 0 px changed");
    let src = ramp();
    for (i, (pts, rising)) in sets.iter().enumerate() {
        let out = decode_file(&r, &format!("c{i}.png"));
        let lut = curves_lut(pts);
        assert_lut_applied(&src, &out, &lut, &format!("{pts:?}"));
        let l: Vec<u8> = (0..256).map(|x| out.pixel(x, 0)[0]).collect();
        for &(x, y) in pts {
            assert_eq!(l[x as usize], y, "{pts:?}");
        }
        if *rising {
            assert!(l.windows(2).all(|w| w[0] <= w[1]), "{pts:?}");
        }
        for w in pts.windows(2) {
            let (lo, hi) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
            assert!((w[0].0..=w[1].0).all(|v| (lo..=hi).contains(&l[v as usize])), "overshoot in {pts:?}");
        }
    }
    // A long point list is clipped in the report.
    let many: Vec<String> = (0..128).map(|i| format!("{},{}", 2 * i, 255 - 2 * i)).collect();
    let rep = run(&r, &format!("r = load(\"ramp.png\")\nr | curves({})", many.join(", "))).unwrap();
    assert!(rep.lines[1].starts_with("l2 curves 0,255 2,253 4,251 "), "{}", rep.lines[1]);
    assert!(rep.lines[1].len() < 120, "{}", rep.lines[1]);

    let msg = |s: &str| run(&r, &format!("r = load(\"ramp.png\")\n{s}")).unwrap_err().to_string();
    let pairs = "give at least 2 points as x,y pairs, e.g. curves(img, 0,0, 128,150, 255,255)";
    assert_eq!(msg("r | curves()"), format!("error l2 c5: curves: {pairs}"));
    assert_eq!(msg("r | curves(0,0)"), format!("error l2 c5: curves: {pairs}"));
    assert_eq!(msg("r | curves(0,0, 64)"), "error l2 c17: curves: points are x,y pairs; got 3 numbers");
    assert_eq!(msg("r | curves(0,0, 64,300)"), "error l2 c20: curves: y=300 must be 0..=255");
    assert_eq!(msg("r | curves(0,0, -1,9)"), "error l2 c17: curves: x=-1 must be 0..=255");
    assert_eq!(
        msg("r | curves(0,0, 9,9, 9,20)"),
        "error l2 c22: curves: x=9 must be greater than the previous point's x=9"
    );
    assert_eq!(
        msg("m = all(r)\nr | curves(0,0, 255,255, m)"),
        "error l3 c26: curves: points must be ints, got mask; give a mask by name: mask=m"
    );
}

/// composite inside an eval: report line, placement, and argument rules.
#[test]
fn m1b_composite_op() {
    let r = root("composite");
    let script = "base = load(\"flats.png\")\n\
                  logo = crop(load(\"lines.png\"), 0, 0, 20, 30)\n\
                  base | composite(logo, -8, 12, opacity=50) | save(\"c.png\")\n\
                  base | composite(logo, x=60, y=-29)";
    let rep = run(&r, script).unwrap();
    assert!(rep.lines[3].starts_with("l3 composite logo at -8,12 opacity=50: "), "{:?}", rep.lines);
    assert!(rep.lines[4].starts_with("l4 composite logo at 60,-29: "), "{:?}", rep.lines);
    let base = decode_file(&r, "flats.png");
    let logo = decode_file(&r, "lines.png").crop(pigment_core::Rect { x: 0, y: 0, w: 20, h: 30 }).unwrap();
    let want = pigment_core::edit::composite(&base, &logo, -8, 12, 50, &pigment_core::Mask::full(64, 64)).unwrap();
    assert!(decode_file(&r, "c.png") == want);

    let msg = |s: &str| {
        run(&r, &format!("base = load(\"flats.png\")\nlogo = crop(base, 0, 0, 20, 30)\n{s}")).unwrap_err().to_string()
    };
    assert_eq!(
        msg("base | composite(logo, 64, 0)"),
        "error l3 c8: composite: top (20x30 at 64,0) does not overlap the 64x64 image"
    );
    assert_eq!(
        msg("base | composite(logo, y=-30)"),
        "error l3 c8: composite: top (20x30 at 0,-30) does not overlap the 64x64 image"
    );
    assert_eq!(
        msg("base | composite(logo, -2147483648, 2147483648)"),
        "error l3 c8: composite: top (20x30 at -2147483648,2147483648) does not overlap the 64x64 image"
    );
    assert_eq!(
        msg("base | composite(logo, 2147483649)"),
        "error l3 c24: composite: x=2147483649 must be -2147483648..=2147483648"
    );
    assert_eq!(msg("base | composite(logo, opacity=101)"), "error l3 c32: composite: opacity=101 must be 0..=100");
    assert_eq!(
        msg("base | composite(logo, mask=all(logo))"),
        "error l3 c29: composite: mask is 20x30 but the image is 64x64"
    );
    assert_eq!(msg("base | composite(7)"), "error l3 c18: composite: top must be image, got int");
}

/// 10x10 grey; `b` differs from `a` by 2 at 2,3, by 41 at 5,5 and by 3 (alpha) at 7,1; at 0,0
/// both are alpha 0 with different RGB, which counts as equal.
fn diff_pair() -> (Image, Image) {
    let mut a = Image::filled(10, 10, [100, 100, 100, 255]);
    a.set_pixel(0, 0, [1, 2, 3, 0]);
    let mut b = a.clone();
    b.set_pixel(0, 0, [9, 9, 9, 0]);
    b.set_pixel(2, 3, [102, 100, 100, 255]);
    b.set_pixel(5, 5, [100, 59, 100, 255]);
    b.set_pixel(7, 1, [100, 100, 100, 252]);
    (a, b)
}

#[test]
fn m1b_diff_vs_max() {
    let r = root("diff_vs");
    let (a, b) = diff_pair();
    fs::write(r.join("a.png"), encode_png(&a).unwrap()).unwrap();
    fs::write(r.join("b.png"), encode_png(&b).unwrap()).unwrap();
    let pre = "a = load(\"a.png\")\nb = load(\"b.png\")\n";
    let ok = |s: &str| run(&r, &format!("{pre}{s}")).unwrap().lines.last().unwrap().clone();
    let fail = |s: &str| {
        let e = run(&r, &format!("{pre}{s}")).unwrap_err();
        assert_eq!(e.exit_code(), 3, "{e}");
        e.msg
    };
    assert_eq!(
        fail("b | check(diff_vs(a))"),
        "check diff_vs(a) failed: 3 px differ by more than 0 in 2,1,6,5: 7,1 2,3 5,5; largest 41 at 5,5; max is 0"
    );
    // n == max passes, max + 1 fails.
    assert_eq!(ok("b | check(diff_vs(a, max=3))"), "l3 check ok: diff_vs");
    assert!(fail("b | check(diff_vs(a, max=2))").ends_with("; max is 2"));
    // A difference equal to tol passes.
    assert_eq!(
        fail("b | check(diff_vs(a, tol=2, max=1))"),
        "check diff_vs(a, tol=2, max=1) failed: 2 px differ by more than 2 in 5,1,3,5: 7,1 5,5; largest 41 at 5,5; \
         max is 1"
    );
    assert_eq!(ok("b | check(diff_vs(a, tol=2, max=2))"), "l3 check ok: diff_vs");
    assert_eq!(ok("check(b, diff_vs(a, 41))"), "l3 check ok: diff_vs");
    // Against itself, and with the pipe's own head, it passes: the reference is explicit.
    assert_eq!(ok("a | check(diff_vs(a))"), "l3 check ok: diff_vs");
    assert_eq!(ok("a | check(diff_vs(a), size_eq(10, 10))"), "l3 check ok: diff_vs size_eq");
    // Sizes must match.
    assert_eq!(
        fail("b | check(diff_vs(crop(a, 0, 0, 5, 4)))"),
        "check diff_vs(crop(a, 0, 0, 5, 4)) failed: image is 10x10 but the reference is 5x4; the sizes must match"
    );
    // More than 8: the first 8 in row order.
    assert_eq!(
        fail("b | levels(out_lo=1) | check(diff_vs(b))"),
        "check diff_vs(b) failed: 99 px differ by more than 0 in 0,0,10,10, first 8: 1,0 2,0 3,0 4,0 5,0 6,0 7,0 8,0; \
         largest 1 at 1,0; max is 0"
    );
    let msg = |s: &str| run(&r, &format!("{pre}{s}")).unwrap_err().msg;
    assert_eq!(msg("b | check(diff_vs(a, tol=256))"), "diff_vs: tol=256 must be 0..=255");
    assert_eq!(msg("b | check(diff_vs(a, max=-1))"), "diff_vs: max=-1 must be 0..=9223372036854775807");
    assert_eq!(msg("b | check(diff_vs(7))"), "diff_vs: ref must be image, got int");
}
