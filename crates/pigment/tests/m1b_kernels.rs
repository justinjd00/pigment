//! M1b kernels inside an eval: goldens, report lines, argument rules, budget reservations,
//! and threads never changing bytes, reports or budget verdicts.

use pigment::{Image, Limits, Sandbox, eval};
use pigment_core::fixtures::{self, Rng};
use pigment_io::encode_png;
use std::fs;
use std::path::PathBuf;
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

fn same_for_all_threads(name: &str, script: &str, outs: &[&str]) {
    let (want, want_files) = run_t(&format!("{name}_1"), script, &limits(1), outs);
    assert!(want.starts_with("ok\n"), "{want}");
    assert!(want_files.iter().all(|f| !f.is_empty()), "{name}: an output is missing");
    for t in [2, 16] {
        let (got, got_files) = run_t(&format!("{name}_{t}"), script, &limits(t), outs);
        assert_eq!(got, want, "{name}: report differs at {t} threads");
        assert!(got_files == want_files, "{name}: file bytes differ at {t} threads");
    }
}

#[test]
fn m1b_threads_1_vs_n_same_bytes() {
    let script = "img = load(\"big.png\")\n\
                  img | palette_map(palette(#000000, #ffffff)) | save(\"pm.png\")\n\
                  img | palette_map(palette(#ff0000, #00ff00, #0000ff), bbox(30, 50, 901, 400)) | save(\"pm_mask.png\")\n\
                  img | resize(w=601) | save(\"rs_down.png\")\n\
                  img | resize(1203, 700) | save(\"rs_up.png\")\n\
                  img | resize(h=300) | save(\"rs_h.png\")";
    same_for_all_threads("pm", script, &["pm.png", "pm_mask.png", "rs_down.png", "rs_up.png", "rs_h.png"]);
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
    let file = fs::metadata(r.join("lines.png")).unwrap().len();
    let lim = Limits { max_eval_bytes: 4 * 96 * 96 + (1 << 20) + file, ..Limits::default() };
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
