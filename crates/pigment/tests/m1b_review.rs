//! Regression tests for the M1b review, groups 2 (batch, sandbox and CLI) and 3 (agent texts,
//! contracts, docs). Each test is named after the defect it pins; every hostile input is built
//! here.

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

// ------------------------------------------------- group 3: agent texts, contracts, docs

/// Review #19: an image piped into a check constructor bound as its first argument. For
/// `diff_vs` that gave false errors ("'tol' given twice") or, with `diff_vs(tol=2)`, a check
/// value that never ran: the eval said ok and exited 0.
#[test]
fn m1b_review_image_piped_into_check_refused() {
    let r = root("check_pipe");
    put(&r, "lines.png", "lines");
    let pre = "a = load(\"lines.png\")\nr = load(\"lines.png\")\n";
    let e = |s: &str| run(&r, &format!("{pre}{s}")).unwrap_err().to_string();
    let teach = |op: &str, ex: &str| format!("{op} is a check; use it inside check(): img | ... | check({ex})");
    assert_eq!(e("a | blur(150) | diff_vs(r)"), format!("error l3 c17: {}", teach("diff_vs", "diff_vs(ref)")));
    assert_eq!(e("a | blur(150) | diff_vs(r, tol=2)"), format!("error l3 c17: {}", teach("diff_vs", "diff_vs(ref)")));
    assert_eq!(e("a | blur(150) | diff_vs(tol=2)"), format!("error l3 c17: {}", teach("diff_vs", "diff_vs(ref)")));
    assert_eq!(e("a | changed_max(3)"), format!("error l3 c5: {}", teach("changed_max", "changed_max(n)")));
    assert_eq!(e("a | size_eq(96, 96)"), format!("error l3 c5: {}", teach("size_eq", "size_eq(w, h)")));
    assert_eq!(e("a | no_new_colors()"), format!("error l3 c5: {}", teach("no_new_colors", "no_new_colors()")));
    assert_eq!(
        e("a | unchanged_outside(all(a))"),
        format!("error l3 c5: {}", teach("unchanged_outside", "unchanged_outside(mask)"))
    );
    assert_eq!(
        e("a | palette_in(all(a), palette(#000))"),
        format!("error l3 c5: {}", teach("palette_in", "palette_in(mask, palette)"))
    );
    // A mask may still be piped into a check that takes one (M1: labels_keep_parentheses...).
    let ok = run(&r, &format!("{pre}c = all(a) | unchanged_outside()\na | blur(150) | check(c, diff_vs(r, tol=255))"));
    assert!(ok.is_ok(), "{ok:?}");
}

/// Review #7 and #20: the sigma error said 0.25-0.29 px was "too small to change an 8-bit
/// image", but blur at sigma 29 changes pixels. The 30 lower bound stays; the claim goes.
#[test]
fn m1b_review_sigma_error_makes_no_false_claim() {
    use pigment_core::kernel::{blur, blur_work};
    use pigment_core::{Image, Mask};
    // The kernel itself changes an opaque 0|255 step at sigma 29.
    let px: Vec<u8> = (0..16).flat_map(|x| if x < 8 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
    let img = Image::from_rgba8(16, 1, px).unwrap();
    let out = blur(&img, 29, &Mask::full(16, 1), 1, &blur_work(16, 1, 29));
    assert_ne!(out.as_rgba8(), img.as_rgba8());
    let r = root("sigma_text");
    put(&r, "lines.png", "lines");
    let msg = |s: &str| run(&r, &format!("page = load(\"lines.png\")\n{s}")).unwrap_err().msg;
    assert_eq!(
        msg("page | blur(29)"),
        "blur: sigma=29 is 0.29 px; sigma is in hundredths of a pixel and must be 30..=2000 (sigma=150 is 1.5 px)"
    );
    assert_eq!(
        msg("page | sharpen(sigma=5)"),
        "sharpen: sigma=5 is 0.05 px; sigma is in hundredths of a pixel and must be 30..=2000 (sigma=150 is 1.5 px)"
    );
}

/// Review #27: output() outside a batch suggested adding --out alone, which the CLI then
/// refuses ("--out works only with --each").
#[test]
fn m1b_review_output_outside_batch_names_each() {
    let r = root("output_outside");
    let e = run(&r, "x = output()").unwrap_err().to_string();
    assert_eq!(
        e,
        "error l1 c5: output() works only in a batch: pigment eval script.pig --each \"pages/*.png\" \
         --out \"out/{stem}.png\""
    );
    // In a batch without --out, the --out hint is right and stays.
    let f = BatchFile { input: "a.png".into(), output: None };
    let e = Session::default().eval_file("x = output()", &sb(&r), &Limits::default(), &f).unwrap_err();
    assert_eq!(e.to_string(), "error l1 c5: output() needs --out, e.g. --out \"out/{stem}.png\"");
}

/// Review #24 (save half): a path without an extension said "unsupported output extension
/// '.'", and an absurd extension was echoed whole (a 100 KB report).
#[test]
fn m1b_review_save_without_extension() {
    let r = root("save_ext");
    put(&r, "lines.png", "lines");
    let e = |s: &str| run(&r, &format!("a = load(\"lines.png\")\n{s}")).unwrap_err();
    let err = e("a | save(\"o/a\")");
    assert_eq!(err.to_string(), "error l2 c10: o/a: no file extension; use .png, .jpg, .jpeg or .webp");
    let long = format!("o/a.{}", "x".repeat(50_000));
    let err = e(&format!("a | save(\"{long}\")")).to_string();
    assert!(err.len() < 300, "{} bytes: {}", err.len(), &err[..300]);
    assert!(err.contains("unsupported output extension '.xxxx"), "{err}");
    assert!(err.ends_with("(supported: .png, .jpg, .jpeg, .webp)"), "{err}");
}

/// Review #23: a single load of a lossless WebP failed the budget with the hint "split the
/// work into several evals", which cannot help; the VP8L table reservation (300x the file
/// size) is what does not fit.
#[test]
fn m1b_review_lossless_webp_budget_names_tables() {
    let r = root("webp_budget");
    let bytes = fs::read(repo().join("tests/golden/det_enc_noise.webp")).unwrap();
    fs::write(r.join("n.webp"), &bytes).unwrap();
    let h = pigment_io::peek_header(&bytes).unwrap();
    assert_eq!(h.tables_bytes, 300 * (bytes.len() as u64 - 20), "VP8L chunk bytes x 300");
    let need = 4 * u64::from(h.width) * u64::from(h.height) + h.scratch_bytes + bytes.len() as u64;
    let load = |max: u64| eval("load(\"n.webp\")", &sb(&r), &Limits { max_eval_bytes: max, ..Limits::default() });
    // Fits without the tables: the tables are the problem.
    let e = load(need - 1).unwrap_err();
    assert_eq!(
        e.msg,
        format!(
            "load: this eval would hold {need} bytes of images, masks and work space; max is {} (limit \
             max_eval_bytes). lossless WebP decoding reserves up to 300x the file size; convert it to PNG",
            need - 1
        )
    );
    // Would not fit even without them: the general hint.
    let e = load(need - h.tables_bytes - 1).unwrap_err();
    assert!(e.msg.ends_with("(limit max_eval_bytes). split the work into several evals"), "{}", e.msg);
    assert!(load(need).is_ok());
    // Other formats never get the WebP hint.
    put(&r, "lines.png", "lines");
    let e = eval("load(\"lines.png\")", &sb(&r), &Limits { max_eval_bytes: 1000, ..Limits::default() }).unwrap_err();
    assert!(e.msg.ends_with("split the work into several evals"), "{}", e.msg);
}

/// Review #8: recolor writes the RGB of alpha-0 pixels (M1 behaviour, pinned by
/// m1_recolor_no_pixel_outside_mask), while the M1b rule said every same-size op keeps those
/// bytes. The rule is narrowed to the M1b ops; this pins the two behaviours the docs now state.
#[test]
fn m1b_review_recolor_transparent_bytes_documented() {
    let r = root("recolor_alpha0");
    let mut px = vec![0u8; 3 * 2 * 4];
    px[..4].copy_from_slice(&[10, 20, 30, 255]);
    let img = pigment_core::Image::from_rgba8(3, 2, px).unwrap();
    fs::write(r.join("rc.png"), pigment_io::encode_png(&img).unwrap()).unwrap();
    // recolor: the five transparent pixels get the new RGB and count as changed.
    let e = run(&r, "page = load(\"rc.png\")\npage | recolor(all(page), #ff0000) | check(changed_max(1))").unwrap_err();
    assert_eq!(e.msg, "check changed_max(1) failed: 6 px changed in 0,0,3,2; max is 1");
    // levels (an M1b op): they keep their bytes.
    let rep = run(&r, "page = load(\"rc.png\")\npage | levels(20, 235) | check(changed_max(1))").unwrap();
    assert_eq!(rep.lines[1], "l2 levels in_lo=20 in_hi=235: 1 px changed in 0,0,1,1");
}
