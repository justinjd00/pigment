//! M1b kernels inside an eval: threads never change bytes, reports or budget verdicts.

use pigment::{Image, Limits, Sandbox, eval};
use pigment_core::fixtures::{self, Rng};
use pigment_io::encode_png;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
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
                  img | palette_map(palette(#ff0000, #00ff00, #0000ff), bbox(30, 50, 901, 400)) | save(\"pm_mask.png\")";
    same_for_all_threads("pm", script, &["pm.png", "pm_mask.png"]);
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
