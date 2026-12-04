//! M0 done criteria: a pipe script processes a test image correctly, the output is
//! byte-identical across platforms (committed golden, checked on Windows and Linux CI),
//! and the agent-facing text is exact.

use pigment::{Limits, Sandbox, eval};
use pigment_core::{Rect, fixtures};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh root containing a copy of every fixture.
fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m0").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    for (n, _) in fixtures::all() {
        fs::copy(repo().join(format!("tests/fixtures/{n}.png")), r.join(format!("{n}.png"))).unwrap();
    }
    r
}

/// Compares with a committed golden file; PIGMENT_BLESS=1 rewrites it instead.
fn golden(name: &str, actual: &[u8]) {
    let path = repo().join("tests/golden").join(name);
    if std::env::var_os("PIGMENT_BLESS").is_some() {
        fs::write(&path, actual).unwrap();
    }
    let want = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        want == actual,
        "{name} differs from golden (PIGMENT_BLESS=1 to update)\n--- got:\n{}",
        String::from_utf8_lossy(actual)
    );
}

fn crop_script() -> String {
    fs::read_to_string(repo().join("tests/scripts/m0_crop.pig")).unwrap()
}

fn run(root: &PathBuf, script: &str) -> Result<pigment::Report, pigment::Error> {
    eval(script, &Sandbox::new(&[root]).unwrap(), &Limits::default())
}

#[test]
fn m0_pipe_crop_matches_golden() {
    let r = root("crop_pixels");
    run(&r, &crop_script()).unwrap();
    let out = pigment_io::decode_png(&fs::read(r.join("out/face.png")).unwrap(), &Limits::default()).unwrap();
    let want = fixtures::lines().crop(Rect { x: 24, y: 24, w: 48, h: 48 }).unwrap();
    assert_eq!(out, want);
    for y in 0..48 {
        for x in 0..48 {
            assert_eq!(out.pixel(x, y), fixtures::lines().pixel(x + 24, y + 24), "({x},{y})");
        }
    }
}

#[test]
fn m0_output_hash_identical_win_linux() {
    // Both CI runners compare against the same committed bytes, so passing on both
    // proves the output is byte-identical across Windows and Linux.
    let r = root("crop_bytes");
    run(&r, &crop_script()).unwrap();
    golden("m0_crop.png", &fs::read(r.join("out/face.png")).unwrap());
}

#[test]
fn m0_feedback_golden() {
    let r = root("feedback");
    let report = run(&r, &crop_script()).unwrap();
    golden("m0_crop.feedback", report.to_string().as_bytes());
}

#[test]
fn m0_parse_error_line_col_didyoumean() {
    let r = root("didyoumean");
    let e = run(&r, "page = load(\"lines.png\")\npage | crp(0, 0, 4, 4)").unwrap_err();
    assert_eq!(e.to_string(), "error l2 c8: unknown op 'crp'. did you mean crop? valid: crop load save");
    let e = run(&r, "page = load(\"lines.png\")\npage | crop(0, 0, 4, 4, hieght=2)").unwrap_err();
    assert_eq!(e.to_string(), "error l2 c25: crop: unknown argument 'hieght'. usage: crop(img, x, y, w, h)");
    let e = run(&r, "page = load(pth=\"lines.png\")").unwrap_err();
    assert_eq!(e.to_string(), "error l1 c13: load: unknown argument 'pth'. did you mean path? usage: load(path)");
    let e = run(&r, "pgae = load(\"lines.png\")\npage | crop(0, 0, 4, 4)").unwrap_err();
    assert_eq!(e.to_string(), "error l2 c1: unknown name 'page'. did you mean pgae? defined: pgae");
    let e = run(&r, "page = load(\"lines.png\")\npage | crop(90, 0, 10, 4)").unwrap_err();
    assert_eq!(
        e.to_string(),
        "error l2 c8: crop 90,0,10,4 is outside the 96x96 image (valid: x+w<=96, y+h<=96, w,h>=1)"
    );
}

#[test]
fn m0_failed_eval_writes_nothing() {
    let r = root("nothing_written");
    let e = run(&r, "load(\"lines.png\") | save(\"out/a.png\")\nload(\"missing.png\")").unwrap_err();
    assert!(e.to_string().starts_with("error l2 c6: missing.png:"), "{e}");
    assert!(!r.join("out").exists(), "no file and no directory may be created on failure");
}

#[test]
fn m0_save_outside_root_is_refused() {
    let r = root("outside");
    let e = run(&r, "load(\"lines.png\") | save(\"../escape.png\")").unwrap_err();
    assert!(e.to_string().contains("'..' is not allowed"), "{e}");
}

#[test]
fn m0_exit_codes() {
    let r = root("exit");
    let bin = env!("CARGO_BIN_EXE_pigment");
    let code = |args: &[&str]| {
        let o = Command::new(bin).args(args).current_dir(&r).output().unwrap();
        (o.status.code().unwrap(), String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let (c, out) = code(&["eval", "-e", "load(\"lines.png\") | crop(0,0,8,8) | save(\"o.png\")"]);
    assert_eq!((c, out.as_str()), (0, "ok\n l1 load lines.png 96x96\n l1 crop 96x96 -> 0,0,8,8\n wrote o.png 8x8\n"));
    let (c, out) = code(&["eval", "-e", "load(\"nope.png\")"]);
    assert_eq!(c, 1);
    assert!(out.ends_with("(nothing written)\n"), "{out}");
    assert_eq!(code(&["eval"]).0, 2);
    assert_eq!(code(&["frobnicate"]).0, 2);
    assert_eq!(code(&["eval", "-e", "x", "--bogus"]).0, 2);
    // Script files go through the sandbox too.
    fs::write(r.join("s.pig"), "load(\"lines.png\")").unwrap();
    assert_eq!(code(&["eval", "s.pig"]).0, 0);
    assert_eq!(code(&["eval", "../s.pig"]).0, 2);
}
