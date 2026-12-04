//! Regression tests for the M1b review, group 2 (batch, sandbox and CLI). Each test is named
//! after the defect it pins; every hostile input is built here.

use pigment::{BatchFile, BatchSummary, Error, Limits, Report, Sandbox, Session, eval, plan_batch, run_batch};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty root.
fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1b_review").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    r
}

/// Copies the fixture `fixture` (flats and gradient are 64x64, lines is 96x96) to `r/path`.
fn put(r: &Path, path: &str, fixture: &str) {
    let p = r.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::copy(repo().join(format!("tests/fixtures/{fixture}.png")), p).unwrap();
}

/// Writes a small non-image file at `r/path`.
fn touch(r: &Path, path: &str) {
    let p = r.join(path);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, b"not an image").unwrap();
}

fn sb(r: &Path) -> Sandbox {
    Sandbox::new(&[r]).unwrap()
}

fn plan(r: &Path, pattern: &str, out: Option<&str>) -> Result<Vec<BatchFile>, String> {
    plan_batch(&sb(r), pattern, out, &Limits::default())
}

fn run(r: &Path, script: &str) -> Result<Report, Error> {
    eval(script, &sb(r), &Limits::default())
}

/// Plans and runs a batch through the library; returns every file's result and the summary.
fn batch(r: &Path, script: &str, pattern: &str, out: &str) -> (Vec<Result<Report, Error>>, BatchSummary) {
    let sb = sb(r);
    let files = plan_batch(&sb, pattern, Some(out), &Limits::default()).unwrap();
    let mut seen = Vec::new();
    let sum = run_batch(script, &sb, &Limits::default(), &Session::default(), &files, |_, res| {
        seen.push(res.clone());
        true
    })
    .unwrap();
    (seen, sum)
}

/// The size of the image at `path`, as the report shows it (`96x96`).
fn size(r: &Path, path: &str) -> String {
    let rep = run(r, &format!("load(\"{path}\")")).unwrap().to_string();
    rep.trim_end().rsplit(' ').next().unwrap().to_string()
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

struct Cli {
    code: i32,
    out: String,
    err: String,
}

fn cli(r: &Path, args: &[&str]) -> Cli {
    let o = Command::new(env!("CARGO_BIN_EXE_pigment")).args(args).current_dir(r).output().unwrap();
    Cli {
        code: o.status.code().unwrap_or(-1),
        out: String::from_utf8_lossy(&o.stdout).into_owned(),
        err: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

/// A usage error: exit 2, nothing on stdout, stderr starts with `pigment: {msg}`.
fn usage(c: &Cli, msg: &str) {
    assert_eq!(c.code, 2, "stdout: {}\nstderr: {}", c.out, c.err);
    assert_eq!(c.out, "");
    assert!(c.err.starts_with(&format!("pigment: {msg}\n")), "stderr: {}", c.err);
}

/// A batch setup error: exit 2, nothing on stdout, exactly `pigment: {msg}` on stderr.
fn refused(c: &Cli, msg: &str) {
    assert_eq!(c.code, 2, "stdout: {}\nstderr: {}", c.out, c.err);
    assert_eq!(c.out, "");
    assert_eq!(c.err, format!("pigment: {msg}\n"));
}

// ---------------------------------------------------------------- #16

/// Review #16: staging a write deleted whatever sat at `<target>.pigment-tmp`, including a
/// user's file and an input of the batch.
#[test]
fn m1b_review_temp_name_never_deletes_existing_file() {
    // A plain save.
    let r = root("tmp_save");
    put(&r, "l.png", "lines");
    fs::write(r.join("a.png.pigment-tmp"), b"user data").unwrap();
    run(&r, "load(\"l.png\") | save(\"a.png\")").unwrap();
    assert_eq!(fs::read(r.join("a.png.pigment-tmp")).unwrap(), b"user data");
    assert_eq!(size(&r, "a.png"), "96x96");
    assert_eq!(names(&r), ["a.png", "a.png.pigment-tmp", "l.png"], "no temp file is left behind");
    // A failed eval does not delete it either.
    let e = run(&r, "load(\"l.png\") | save(\"a.png\")\nload(\"nope.png\")").unwrap_err();
    assert_eq!(e.disk_state(), "(nothing written)");
    assert_eq!(fs::read(r.join("a.png.pigment-tmp")).unwrap(), b"user data");

    // A batch whose second input is named like the first file's temp file.
    let r = root("tmp_batch");
    put(&r, "l.png", "lines");
    run(&r, "load(\"l.png\") | save(\"in/a.webp\")").unwrap();
    put(&r, "in/a.png.pigment-tmp", "flats");
    let input = fs::read(r.join("in/a.png.pigment-tmp")).unwrap();
    let (res, sum) = batch(&r, "load(input()) | save(output())", "in/*", "in/{stem}.png");
    assert_eq!(sum.line(), "batch 2 ok, 0 failed", "{res:?}");
    assert_eq!(fs::read(r.join("in/a.png.pigment-tmp")).unwrap(), input);
    assert_eq!((size(&r, "in/a.png"), size(&r, "in/a.png.png")), ("96x96".into(), "64x64".into()));
}

// ---------------------------------------------------------------- #13

/// Whether NTFS gives `dir`'s new long-named files an 8.3 short name.
#[cfg(windows)]
fn short_names_on(dir: &Path) -> bool {
    let probe = dir.join("probeprobe.png");
    fs::write(&probe, b"x").unwrap();
    let on = long_name(&dir.join("PROBEP~1.PNG")).is_some_and(|p| p.ends_with("probeprobe.png"));
    fs::remove_file(probe).unwrap();
    on
}

/// The long name of `p`, if it exists.
#[cfg(windows)]
fn long_name(p: &Path) -> Option<PathBuf> {
    fs::canonicalize(p).ok()
}

/// Review #13: an output spelled like the 8.3 short name of an existing file replaced that
/// file, while the report said every file was written.
#[cfg(windows)]
#[test]
fn m1b_review_short_name_alias_refused() {
    let r = root("short_names");
    if !short_names_on(&r) {
        eprintln!("skipping m1b_review_short_name_alias_refused: this volume makes no 8.3 short names");
        return;
    }
    let script = "load(input()) | save(output())";
    // (A) Two outputs of one batch: the first gets the short name the second asks for. The
    // literal short-form name is created first, so the long name gets `~2` in `in/`.
    put(&r, "in/aaaaaa~1.png", "flats");
    put(&r, "in/aaaaaaaaaa.png", "lines");
    let (res, sum) = batch(&r, script, "in/*.png", "out/{stem}.png");
    assert!(res[0].is_ok(), "{:?}", res[0]);
    assert_eq!(
        res[1].as_ref().unwrap_err().msg,
        "out/aaaaaa~1.png: is a short (8.3) name of the existing file out/aaaaaaaaaa.png; use another name"
    );
    assert_eq!(sum.line(), "batch 1 ok, 1 failed: in/aaaaaa~1.png");
    assert_eq!(names(&r.join("out")), ["aaaaaaaaaa.png"]);
    assert_eq!(size(&r, "out/aaaaaaaaaa.png"), "96x96");

    // (B) An output that is the short name of an input is refused before anything runs.
    put(&r, "in2/bbbbbbzzzz.png", "lines");
    put(&r, "in2/bbbbbb~.png", "flats");
    assert_eq!(
        plan(&r, "in2/*", Some("in2/{stem}1.png")).unwrap_err(),
        "--out \"in2/{stem}1.png\": in2/bbbbbb~1.png: is a short (8.3) name of the existing file \
         in2/bbbbbbzzzz.png; use another name"
    );
    assert_eq!(names(&r.join("in2")), ["bbbbbbzzzz.png", "bbbbbb~.png"]);

    // (C) Two saves of one eval: the second rename would land on the first file's short name.
    let rep = run(
        &r,
        "load(\"in/aaaaaaaaaa.png\") | save(\"o3/cccccccccc.png\")\nload(\"in/aaaaaa~1.png\") | save(\"o3/cccccc~1.png\")",
    );
    match rep {
        Ok(_) => assert_eq!(names(&r.join("o3")), ["cccccc~1.png", "cccccccccc.png"], "both files must exist"),
        Err(e) => {
            assert_eq!(
                e.msg,
                "o3/cccccc~1.png: is a short (8.3) name of the existing file o3/cccccccccc.png; use another name"
            );
            assert_eq!(e.disk_state(), "(partial write: o3/cccccccccc.png)");
            assert_eq!(size(&r, "o3/cccccccccc.png"), "96x96");
        }
    }
    // A save to an existing file's short name is refused before anything is written.
    let e = run(&r, "load(\"in/aaaaaa~1.png\") | save(\"out/AAAAAA~1.PNG\")").unwrap_err();
    assert_eq!(
        e.msg,
        "out/AAAAAA~1.PNG: is a short (8.3) name of the existing file out/aaaaaaaaaa.png; use another name"
    );
    assert_eq!(size(&r, "out/aaaaaaaaaa.png"), "96x96");
}

// ---------------------------------------------------------------- #14

/// Review #14: the case-folding key used `str::to_lowercase`, whose final-sigma rule kept
/// `aΣ1` and `aσ1` apart although NTFS treats them as one name.
#[test]
fn m1b_review_case_fold_has_no_final_sigma() {
    let r = root("sigma");
    touch(&r, "in/aΣ1.png");
    touch(&r, "in/aσ1.webp");
    assert_eq!(
        plan(&r, "in/*", Some("out/{stem}.png")).unwrap_err(),
        "in/aΣ1.png and in/aσ1.webp would both be saved as out/aσ1.png (file names are compared ignoring case); \
         rename one of them or narrow --each"
    );
    // An output that folds to another input's name.
    let r = root("sigma_input");
    touch(&r, "in/aΣ1x.png");
    touch(&r, "in/aσ1.webp");
    assert_eq!(
        plan(&r, "in/*", Some("in/{stem}x.png")).unwrap_err(),
        "in/aσ1x.png would overwrite the input in/aΣ1x.png; write the outputs to another directory, \
         e.g. --out \"out/{stem}.png\""
    );
    // Two saves of one eval.
    let r = root("sigma_eval");
    put(&r, "l.png", "lines");
    put(&r, "f.png", "flats");
    let e = run(&r, "load(\"l.png\") | save(\"aΣ1.png\")\nload(\"f.png\") | save(\"aσ1.png\")").unwrap_err();
    assert_eq!(e.msg, "aσ1.png is already saved at l1; save each file once");
    assert_eq!(e.disk_state(), "(nothing written)");
    assert_eq!(names(&r), ["f.png", "l.png"]);
}

// ---------------------------------------------------------------- #15

/// Review #15: names Windows forbids were accepted until the file was opened, after the
/// directories were made; Linux wrote them.
#[test]
fn m1b_review_forbidden_name_chars_refused_up_front() {
    let r = root("forbidden");
    put(&r, "pages/a.png", "lines");
    fs::write(r.join("s.pig"), "load(input()) | save(output())").unwrap();
    for c in ['<', '>', '"', '|', '?', '*'] {
        let out = format!("out2/sub/{{stem}}{c}.png");
        refused(
            &cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", &out]),
            &format!("--out \"{out}\": out2/sub/a{c}.png: '{c}' is not allowed in a file name"),
        );
        assert_eq!(
            sb(&r).check_write(&format!("new/a{c}.png")).unwrap_err(),
            format!("new/a{c}.png: '{c}' is not allowed in a file name")
        );
        if c != '"' {
            let e = run(&r, &format!("load(\"pages/a.png\") | save(\"new/a{c}.png\")")).unwrap_err();
            assert_eq!(e.msg, format!("new/a{c}.png: '{c}' is not allowed in a file name"));
            assert_eq!(e.disk_state(), "(nothing written)");
        }
    }
    for c in ['\u{1}', '\n', '\u{1f}', '\u{7f}', '\u{85}'] {
        let e = sb(&r).check_write(&format!("new/a{c}.png")).unwrap_err();
        let n = c as u32;
        assert_eq!(e, format!("new/a\\u{{{n:x}}}.png: control character U+{n:04X} is not allowed in a file name"));
        assert!(!e.contains(c), "the raw control character is never echoed");
    }
    // Directories too.
    let e = run(&r, "load(\"pages/a.png\") | save(\"n|ew/a.png\")").unwrap_err();
    assert_eq!(e.msg, "n|ew/a.png: '|' is not allowed in a file name");
    assert_eq!(names(&r), ["pages", "s.pig"], "no directory is created");
}

/// Review #15, second half: a write that fails while staging removes the directories it made.
#[test]
fn m1b_review_failed_staging_leaves_no_directories() {
    let r = root("staging_dirs");
    put(&r, "l.png", "lines");
    // A staged write dropped without commit takes its new directories with it.
    let s = sb(&r).stage_write("new/sub/a.bin", b"x").unwrap();
    assert!(r.join("new/sub").is_dir());
    drop(s);
    assert_eq!(names(&r), ["l.png"]);
    // The second save's file name is too long for any file system: staging fails after the
    // first save made its directory.
    let long = "x".repeat(300);
    let e = run(&r, &format!("a = load(\"l.png\")\na | save(\"n1/a.png\")\na | save(\"n2/{long}.png\")")).unwrap_err();
    assert_eq!(e.disk_state(), "(nothing written)", "{e}");
    assert_eq!(names(&r), ["l.png"]);
    // Two staged files in one new directory: dropping both, newest first, removes it.
    let sbx = sb(&r);
    let a = sbx.stage_write("n3/a.bin", b"a").unwrap();
    let b = sbx.stage_write("n3/b.bin", b"b").unwrap();
    drop(b);
    drop(a);
    assert_eq!(names(&r), ["l.png"]);
    // A committed write keeps its directory.
    sbx.stage_write("n4/a.bin", b"a").unwrap().commit().unwrap();
    assert_eq!(fs::read(r.join("n4/a.bin")).unwrap(), b"a");
}

// ---------------------------------------------------------------- #17, #18

/// Review #17: a second script got the hint to quote the --each pattern.
#[test]
fn m1b_review_second_script_not_blamed_on_shell() {
    let r = root("two_scripts");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "lines");
    fs::write(r.join("s.pig"), "load(input())").unwrap();
    fs::write(r.join("c.pig"), "load(input())").unwrap();
    let one = "give exactly one script";
    usage(&cli(&r, &["eval", "-e", "load(input())", "--each", "pages/*.png", "-e", "x=1"]), one);
    usage(&cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "-"]), one);
    usage(&cli(&r, &["eval", "s.pig", "c.pig", "--each", "pages/*.png"]), one);
    // The same with a pattern that has no wildcard.
    usage(&cli(&r, &["eval", "s.pig", "--each", "pages/a.png", "-"]), one);
    usage(&cli(&r, &["eval", "s.pig", "--each", "pages/a.png", "-e", "x=1"]), one);
    usage(&cli(&r, &["eval", "s.pig", "c.pig", "--each", "pages/a.png"]), one);
    usage(&cli(&r, &["eval", "s.pig", "--each", "pages/a.png", "--threads", "2", "c.pig"]), one);
    // A pattern the shell expanded still gets the hint.
    usage(
        &cli(&r, &["eval", "-e", "load(input())", "--each", "pages/a.png", "pages/b.png"]),
        "extra argument 'pages/b.png'; quote the --each pattern so the shell does not expand it",
    );
}

/// Review #18: `--each ""` said the pattern "ends in '/'".
#[test]
fn m1b_review_empty_each_pattern() {
    let r = root("empty_pattern");
    fs::write(r.join("s.pig"), "load(input())").unwrap();
    refused(&cli(&r, &["eval", "s.pig", "--each", ""]), "--each needs a pattern, e.g. --each \"pages/*.png\"");
    assert_eq!(sb(&r).glob("", 10).unwrap_err(), "empty pattern; give a file pattern, e.g. \"pages/*.png\"");
}

// ---------------------------------------------------------------- #24, #26

/// Review #24 (batch half): an --out without an extension reported "unsupported output
/// extension '.'" for the first expanded file, not the template.
#[test]
fn m1b_review_out_without_extension_names_template() {
    let r = root("no_ext");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.c.png", "lines");
    assert_eq!(
        plan(&r, "pages/*.png", Some("out/{stem}")).unwrap_err(),
        "--out \"out/{stem}\": for pages/a.png the file name would be \"a\", which has no extension; \
         add one, e.g. --out \"out/{stem}.png\""
    );
    assert_eq!(
        plan(&r, "pages/b.c.png", Some("out/{stem}")).unwrap_err(),
        "--out \"out/{stem}\": out/b.c: unsupported output extension '.c' (supported: .png, .jpg, .jpeg, .webp)"
    );
}

/// Review #26: a nested placeholder was reported as "unknown placeholder {stem}".
#[test]
fn m1b_review_nested_placeholder_quoted_whole() {
    let r = root("nested");
    put(&r, "pages/a.png", "lines");
    for (out, bad) in [
        ("out/{st{stem}em}.png", "{st{stem}em}"),
        ("out/{{stem}}.png", "{{stem}}"),
        ("out/{stem}}.png", "}"),
        ("out/{name}.png", "{name}"),
        ("out/{stem.png", "{stem.png"),
    ] {
        assert_eq!(
            plan(&r, "pages/*.png", Some(out)).unwrap_err(),
            format!("--out \"{out}\": unknown placeholder {bad}; only {{stem}} is supported")
        );
    }
}

// ---------------------------------------------------------------- #25

/// Review #25: names with spaces made the summary ambiguous.
#[test]
fn m1b_review_names_with_spaces_quoted() {
    let r = root("spaces");
    put(&r, "sp/a b.png", "lines");
    put(&r, "sp/c.png", "lines");
    fs::write(r.join("f.pig"), "x = load(input())\nx | check(size_eq(1, 1)) | save(output())").unwrap();
    let c = cli(&r, &["eval", "f.pig", "--each", "sp/*.png", "--out", "o/{stem} x.png"]);
    assert_eq!(c.code, 3, "{}", c.err);
    let lines: Vec<&str> = c.out.lines().collect();
    assert_eq!(lines[0], "file \"sp/a b.png\" -> \"o/a b x.png\"");
    assert!(lines.contains(&"file sp/c.png -> \"o/c x.png\""), "{}", c.out);
    assert_eq!(*lines.last().unwrap(), "batch 0 ok, 2 failed: \"sp/a b.png\" sp/c.png");
}

/// Review #25: glob passed names with control characters through, so a crafted name could
/// forge report lines.
#[cfg(target_os = "linux")]
#[test]
fn m1b_review_glob_refuses_control_chars() {
    let r = root("ctrl");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b\nwrote x.png", "lines");
    assert_eq!(
        sb(&r).glob("pages/*.png", 10).unwrap_err(),
        "pages/b\\u{a}wrote x.png: a file name containing a control character is not supported; rename the file"
    );
    assert_eq!(sb(&r).glob("pages/a*.png", 10).unwrap(), ["pages/a.png"]);
}
