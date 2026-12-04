//! M1b: batch runs (`--each` / `--out`), glob, `input()` / `output()`, the batch save rule and
//! the new CLI flags.

use pigment::{
    BatchFile, BatchSummary, Error, ErrorKind, Limits, Report, Sandbox, Session, eval, plan_batch, run_batch,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty root.
fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1b_batch").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    r
}

/// Copies the fixture `fixture` to `r/path`, creating directories.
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

fn glob(r: &Path, pattern: &str) -> Result<Vec<String>, String> {
    sb(r).glob(pattern, 10_000)
}

fn plan(r: &Path, pattern: &str, out: Option<&str>) -> Result<Vec<BatchFile>, String> {
    plan_batch(&sb(r), pattern, out, &Limits::default())
}

type FileResult = (String, Result<Report, Error>);

/// Plans and runs a batch through the library; returns every file's result and the summary.
fn batch_with(
    r: &Path,
    script: &str,
    pattern: &str,
    out: Option<&str>,
    limits: &Limits,
    mut between: impl FnMut(&BatchFile),
) -> (Vec<FileResult>, BatchSummary) {
    let sb = sb(r);
    let files = plan_batch(&sb, pattern, out, limits).unwrap();
    let mut seen = Vec::new();
    let summary = run_batch(script, &sb, limits, &Session::default(), &files, |f, res| {
        seen.push((f.input.clone(), res.clone()));
        between(f);
        true
    })
    .unwrap();
    (seen, summary)
}

fn batch(r: &Path, script: &str, pattern: &str, out: Option<&str>) -> (Vec<FileResult>, BatchSummary) {
    batch_with(r, script, pattern, out, &Limits::default(), |_| {})
}

fn err_of(res: &Result<Report, Error>) -> String {
    res.as_ref().unwrap_err().to_string()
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

fn script(r: &Path, text: &str) {
    fs::write(r.join("s.pig"), text).unwrap();
}

/// A directory link: a symlink on Unix, a junction on Windows (no admin rights needed).
fn link_dir(link: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link).is_ok();
    #[cfg(windows)]
    return Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .is_ok_and(|o| o.status.success());
}

/// A file symlink; false where the OS does not allow it (Windows without developer mode).
fn link_file(link: &Path, target: &Path) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link).is_ok();
    #[cfg(windows)]
    return std::os::windows::fs::symlink_file(target, link).is_ok();
}

fn unlink_dir(link: &Path) {
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
}

fn normalized(p: &Path) -> String {
    p.to_str().unwrap().replace('\\', "/")
}

// ---------------------------------------------------------------- glob

#[test]
fn glob_star_question_casefold_per_char() {
    let r = root("casefold");
    for n in ["Page1.PNG", "page22.png", "İx.png", "ix.png", "ıy.png", "notes.txt"] {
        touch(&r, &format!("d/{n}"));
    }
    assert_eq!(glob(&r, "d/page?.png").unwrap(), ["d/Page1.PNG"]);
    assert_eq!(glob(&r, "d/PAGE*.png").unwrap(), ["d/Page1.PNG", "d/page22.png"]);
    // `?` is one character, even one whose lower case is two (İ -> i̇).
    assert_eq!(glob(&r, "d/?x.png").unwrap(), ["d/ix.png", "d/İx.png"]);
    // Case is folded per character: İ matches only itself, ı matches I through its upper case.
    assert_eq!(glob(&r, "d/İX.PNG").unwrap(), ["d/İx.png"]);
    assert_eq!(glob(&r, "d/iX.png").unwrap(), ["d/ix.png"]);
    assert_eq!(glob(&r, "d/IY.png").unwrap(), ["d/ıy.png"]);
    assert_eq!(glob(&r, "d/*.txt").unwrap(), ["d/notes.txt"]);
    assert_eq!(glob(&r, "d/*").unwrap().len(), 6);
    assert_eq!(glob(&r, "d/*x*").unwrap(), ["d/ix.png", "d/notes.txt", "d/İx.png"]);
    assert_eq!(glob(&r, "d/*.jpg").unwrap(), Vec::<String>::new());
    // `\` in the pattern is a separator, as in every script path.
    assert_eq!(glob(&r, "d\\page?.png").unwrap(), ["d/Page1.PNG"]);
}

#[test]
fn glob_wildcard_only_in_file_name() {
    let r = root("wild_dir");
    put(&r, "pages/a.png", "lines");
    script(&r, "load(input())");
    for (pat, want) in [
        ("p*/a.png", "p*/a.png: * and ? work only in the file name, not in a directory"),
        ("pa?es/a.png", "pa?es/a.png: * and ? work only in the file name, not in a directory"),
        ("pages/**.png", "pages/**.png: '**' is not supported; * and ? match inside one directory"),
        ("**/a.png", "**/a.png: '**' is not supported; * and ? match inside one directory"),
        ("pages/", "pages/: ends in '/'; add a file pattern, e.g. \"pages/*.png\""),
    ] {
        refused(&cli(&r, &["eval", "s.pig", "--each", pat]), want);
    }
    // Directory errors use the sandbox texts.
    assert_eq!(plan(&r, "nope/*.png", None).unwrap_err(), "nope/: not found");
    assert_eq!(plan(&r, "pages/a.png/*.png", None).unwrap_err(), "pages/a.png/: not a directory");
    assert_eq!(plan(&r, "../*.png", None).unwrap_err(), "../: '..' is not allowed; paths stay inside the root");
}

#[test]
fn glob_hidden_skipped() {
    let r = root("hidden");
    for n in [".hidden.png", "a.png", ".git/b.png"] {
        touch(&r, n);
    }
    assert_eq!(glob(&r, "*.png").unwrap(), ["a.png"]);
    assert_eq!(glob(&r, "*").unwrap(), ["a.png"]);
    assert!(glob(&r, "?hidden.png").unwrap().is_empty());
    assert_eq!(glob(&r, ".*.png").unwrap(), [".hidden.png"]);
    assert_eq!(glob(&r, ".HIDDEN.png").unwrap(), [".hidden.png"]);
}

#[test]
fn glob_sorted_byte_order() {
    let r = root("sorted");
    for n in ["p2.png", "p10.png", "a.png", "P1.png"] {
        put(&r, &format!("pages/{n}"), "flats");
    }
    let want = ["pages/P1.png", "pages/a.png", "pages/p10.png", "pages/p2.png"];
    assert_eq!(glob(&r, "pages/*.png").unwrap(), want);
    let files = plan(&r, "pages/*.png", Some("out/{stem}.png")).unwrap();
    let inputs: Vec<&str> = files.iter().map(|f| f.input.as_str()).collect();
    assert_eq!(inputs, want);
    assert_eq!(files[0].output.as_deref(), Some("out/P1.png"));
}

#[test]
fn glob_skips_dirs() {
    let r = root("dirs");
    touch(&r, "e.png");
    fs::create_dir_all(r.join("d.png")).unwrap();
    let outside = root("dirs_outside");
    // A link to a directory is a directory too.
    assert!(link_dir(&r.join("j.png"), &outside));
    assert_eq!(glob(&r, "*.png").unwrap(), ["e.png"]);
    assert_eq!(glob(&r, "*").unwrap(), ["e.png"]);
}

#[test]
fn glob_root_dir_patterns() {
    let r = root("rootdir");
    put(&r, "pages/a.png", "lines");
    let inner = sb(&r);
    // An absolute pattern inside a root works and keeps its spelling.
    let abs = normalized(&r);
    assert_eq!(inner.glob(&format!("{abs}/pages/*.png"), 10).unwrap(), [format!("{abs}/pages/a.png")]);
    // The file-system root is outside this sandbox.
    assert_eq!(inner.glob("/*.png", 10).unwrap_err(), "/: outside the allowed roots");
    #[cfg(windows)]
    {
        let drive = &abs[..2]; // "C:"
        assert_eq!(
            inner.glob(&format!("{drive}/*.png"), 10).unwrap_err(),
            format!("{drive}/: outside the allowed roots")
        );
        let top = Sandbox::new(&[format!("{drive}/")]).unwrap();
        assert!(top.glob("/*.png", 1_000_000).is_ok());
        let all = top.glob(&format!("{drive}/*"), 1_000_000).unwrap();
        assert!(all.iter().all(|p| p.starts_with(&format!("{drive}/"))), "{all:?}");
    }
    #[cfg(not(windows))]
    {
        let top = Sandbox::new(&["/"]).unwrap();
        assert!(top.glob("/*.png", 1_000_000).is_ok());
        let all = top.glob("/*", 1_000_000).unwrap();
        assert!(all.iter().all(|p| p.starts_with('/')), "{all:?}");
        assert_eq!(top.glob("C:/*.png", 10).unwrap_err(), "C:/: ':' is not allowed in a file name");
    }
}

#[test]
fn glob_symlink_or_junction_escape_aborts() {
    let base = root("escape");
    let (r, outside) = (base.join("root"), base.join("outside"));
    put(&outside, "secret.png", "lines");
    put(&r, "pages/a.png", "lines");
    script(&r, "load(input()) | save(output())");
    assert!(link_dir(&r.join("jn"), &outside), "cannot create a directory link");
    assert_eq!(plan(&r, "jn/*.png", Some("out/{stem}.png")).unwrap_err(), "jn/: outside the allowed roots");
    refused(
        &cli(&r, &["eval", "s.pig", "--each", "jn/*.png", "--out", "out/{stem}.png"]),
        "jn/: outside the allowed roots",
    );
    // A file link inside the listed directory aborts the whole batch, not just its file.
    if link_file(&r.join("pages/b.png"), &outside.join("secret.png")) {
        assert_eq!(
            plan(&r, "pages/*.png", Some("out/{stem}.png")).unwrap_err(),
            "pages/b.png: outside the allowed roots"
        );
        refused(
            &cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/{stem}.png"]),
            "pages/b.png: outside the allowed roots",
        );
    } else {
        eprintln!("skipping the file-link half: cannot create file symlinks here");
    }
    assert!(!r.join("out").exists(), "nothing may run before the batch is planned");
}

#[cfg(target_os = "linux")]
#[test]
fn glob_reserved_name_aborts() {
    let r = root("reserved");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/con.png", "lines");
    assert_eq!(plan(&r, "pages/*.png", None).unwrap_err(), "pages/con.png: 'con.png' is a reserved device name");
}

#[cfg(target_os = "linux")]
#[test]
fn glob_backslash_name_aborts() {
    let r = root("backslash");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b\\c.png", "lines");
    assert_eq!(
        glob(&r, "pages/*.png").unwrap_err(),
        "pages/b\\c.png: a file name containing '\\' is not supported; rename the file"
    );
    assert_eq!(glob(&r, "pages/a*.png").unwrap(), ["pages/a.png"]);
}

#[cfg(target_os = "linux")]
#[test]
fn glob_non_utf8_ignored() {
    use std::os::unix::ffi::OsStrExt;
    let r = root("non_utf8");
    put(&r, "pages/a.png", "lines");
    fs::write(r.join("pages").join(std::ffi::OsStr::from_bytes(b"\xff.png")), b"x").unwrap();
    assert_eq!(glob(&r, "pages/*.png").unwrap(), ["pages/a.png"]);
    assert_eq!(glob(&r, "pages/*").unwrap(), ["pages/a.png"]);
}

#[test]
fn glob_cap_max_batch_files() {
    let r = root("cap");
    for n in ["a", "b", "c"] {
        put(&r, &format!("{n}.png"), "flats");
    }
    let lim = Limits { max_batch_files: 3, ..Limits::default() };
    assert_eq!(sb(&r).glob("*.png", 3).unwrap().len(), 3);
    assert_eq!(plan_batch(&sb(&r), "*.png", Some("out/{stem}.png"), &lim).unwrap().len(), 3);
    put(&r, "d.png", "flats");
    let want = "*.png: matches more than 3 files (limit max_batch_files); narrow the pattern";
    assert_eq!(sb(&r).glob("*.png", 3).unwrap_err(), want);
    assert_eq!(plan_batch(&sb(&r), "*.png", Some("out/{stem}.png"), &lim).unwrap_err(), want);
    // Files that do not match do not count.
    assert_eq!(plan_batch(&sb(&r), "?.png", None, &Limits { max_batch_files: 4, ..lim }).unwrap().len(), 4);
}

#[test]
fn glob_no_match_exit_2() {
    let r = root("nomatch");
    put(&r, "pages/a.png", "lines");
    script(&r, "load(input())");
    refused(&cli(&r, &["eval", "s.pig", "--each", "pages/*.jpg"]), "--each \"pages/*.jpg\" matched no files");
}

// ---------------------------------------------------------------- batch

#[test]
fn m1b_batch_respects_root_atomic_per_file() {
    let r = root("atomic");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "flats");
    put(&r, "pages/c.png", "lines");
    script(&r, "img = load(input())\nimg | crop(0, 0, 8, 8) | save(output())\nimg | check(size_eq(96, 96))");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/{stem}.png"]);
    assert_eq!(c.code, 3, "{}", c.out);
    let mut names: Vec<String> =
        fs::read_dir(r.join("out")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["a.png", "c.png"], "the failed file's output must be absent, with no temp file left");
}

#[test]
fn m1b_batch_report_golden() {
    let r = root("golden");
    put(&r, "pages/a.png", "flats");
    put(&r, "pages/b.png", "lines");
    put(&r, "pages/c.png", "gradient");
    script(
        &r,
        "# One script, run once per file.\n\
         page = load(input())\n\
         page | blur(150) | check(size_eq(64, 64)) | save(output())\n",
    );
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/{stem}.png"]);
    assert_eq!(c.code, 3, "{}", c.out);
    assert_eq!(c.err, "");
    let p = repo().join("tests/golden/m1b_batch.feedback");
    if std::env::var_os("PIGMENT_BLESS").is_some() {
        fs::write(&p, &c.out).unwrap();
    }
    let want = fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e} (PIGMENT_BLESS=1 to create)", p.display()));
    assert!(want == c.out, "m1b_batch.feedback differs (PIGMENT_BLESS=1 to update)\n--- got:\n{}", c.out);
    assert!(r.join("out/a.png").exists() && r.join("out/c.png").exists() && !r.join("out/b.png").exists());
}

#[test]
fn m1b_batch_exit_codes() {
    let r = root("exit");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "flats");
    touch(&r, "pages/c.png");
    let s = "img = load(input())\nimg | check(size_eq(96, 96))\n";
    script(&r, s);
    let run = |each: &str| cli(&r, &["eval", "s.pig", "--each", each]);
    let c = run("pages/a.png");
    assert_eq!((c.code, c.out.lines().last()), (0, Some("batch 1 ok, 0 failed")), "{}", c.out);
    let c = run("pages/c.png");
    assert_eq!((c.code, c.out.lines().last()), (1, Some("batch 0 ok, 1 failed: pages/c.png")), "{}", c.out);
    let c = run("pages/b.png");
    assert_eq!((c.code, c.out.lines().last()), (3, Some("batch 0 ok, 1 failed: pages/b.png")), "{}", c.out);
    let c = run("pages/*.png");
    assert_eq!((c.code, c.out.lines().last()), (1, Some("batch 1 ok, 2 failed: pages/b.png pages/c.png")), "{}", c.out);
    // A script error (a crop larger than the 64x64 file) is 1 as well, next to a file that passes.
    put(&r, "crop/a.png", "lines");
    put(&r, "crop/b.png", "flats");
    fs::write(r.join("crop.pig"), "load(input()) | crop(0, 0, 90, 90)").unwrap();
    let c = cli(&r, &["eval", "crop.pig", "--each", "crop/*.png"]);
    assert_eq!((c.code, c.out.lines().last()), (1, Some("batch 1 ok, 1 failed: crop/b.png")), "{}", c.out);
    assert!(c.out.contains("\nerror l1 c17: crop 0,0,90,90 is outside the 64x64 image"), "{}", c.out);
    // Only check failures: 3; any other error wins.
    let sum = |kinds: &[ErrorKind]| BatchSummary {
        ok: 1,
        failed: kinds.iter().enumerate().map(|(i, k)| (format!("f{i}.png"), *k)).collect(),
    };
    assert_eq!(sum(&[]).exit_code(), 0);
    assert_eq!(sum(&[ErrorKind::Check, ErrorKind::Check]).exit_code(), 3);
    assert_eq!(sum(&[ErrorKind::Check, ErrorKind::Script]).exit_code(), 1);
    assert_eq!(sum(&[ErrorKind::Io]).exit_code(), 1);
    // At most 20 names.
    let line = sum(&[ErrorKind::Check; 25]).line();
    assert!(line.starts_with("batch 1 ok, 25 failed: f0.png f1.png "), "{line}");
    assert!(line.ends_with(" f19.png and 5 more"), "{line}");
}

#[test]
fn m1b_batch_out_collision_up_front() {
    let r = root("collision");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "lines");
    touch(&r, "pages/a.jpg");
    script(&r, "load(input()) | save(output())");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/x.png"]);
    refused(
        &c,
        "--out \"out/x.png\" has no {stem}, so every file would be saved as out/x.png; use e.g. --out \"out/{stem}.png\"",
    );
    // One file needs no {stem}.
    assert_eq!(plan(&r, "pages/a.png", Some("out/x.png")).unwrap()[0].output.as_deref(), Some("out/x.png"));
    // Two inputs with the same stem.
    assert_eq!(
        plan(&r, "pages/a.*", Some("out/{stem}.png")).unwrap_err(),
        "pages/a.jpg and pages/a.png would both be saved as out/a.png; rename one of them or narrow --each"
    );
    assert!(!r.join("out").exists());
    #[cfg(target_os = "linux")]
    {
        put(&r, "caps/A.png", "lines");
        put(&r, "caps/a.png", "lines");
        assert_eq!(
            plan(&r, "caps/*.png", Some("out/{stem}.png")).unwrap_err(),
            "caps/A.png and caps/a.png would both be saved as out/a.png (file names are compared ignoring case); \
             rename one of them or narrow --each"
        );
    }
}

#[test]
fn m1b_batch_out_overwrites_input_refused() {
    let r = root("overwrite");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/a2.png", "lines");
    script(&r, "load(input()) | save(output())");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/a.png", "--out", "pages/{stem}.png"]);
    refused(
        &c,
        "pages/a.png would overwrite the input pages/a.png; write the outputs to another directory, e.g. --out \"out/{stem}.png\"",
    );
    // Any input of the batch counts, not just the file's own.
    assert_eq!(
        plan(&r, "pages/*.png", Some("pages/{stem}2.png")).unwrap_err(),
        "pages/a2.png would overwrite the input pages/a2.png; write the outputs to another directory, e.g. --out \"out/{stem}.png\""
    );
    assert_eq!(fs::read(r.join("pages/a.png")).unwrap(), fs::read(repo().join("tests/fixtures/lines.png")).unwrap());
}

#[test]
fn m1b_batch_stem_rules() {
    let r = root("stem");
    for n in ["a.b.png", ".hidden.png", "noext", "..png", "...png"] {
        touch(&r, &format!("d/{n}"));
    }
    let out = |pattern: &str, out: &str| -> Result<Vec<String>, String> {
        plan(&r, pattern, Some(out)).map(|fs| fs.into_iter().map(|f| f.output.unwrap()).collect())
    };
    assert_eq!(
        out("d/*", "o/{stem}/x.png").unwrap_err(),
        "--out \"o/{stem}/x.png\": {stem} may appear only in the file name, not in a directory"
    );
    assert_eq!(
        out("d/*", "o/{name}.png").unwrap_err(),
        "--out \"o/{name}.png\": unknown placeholder {name}; only {stem} is supported"
    );
    assert_eq!(
        out("d/*", "o/{stem.png").unwrap_err(),
        "--out \"o/{stem.png\": unknown placeholder {stem.png; only {stem} is supported"
    );
    // The stem drops the last extension only.
    assert_eq!(out("d/a.b.png", "o/{stem}.webp").unwrap(), ["o/a.b.webp"]);
    assert_eq!(out("d/.hidden.png", "o/{stem}.webp").unwrap(), ["o/.hidden.webp"]);
    assert_eq!(out("d/noext", "o/{stem}.webp").unwrap(), ["o/noext.webp"]);
    assert_eq!(out("d/..png", "o/{stem}.webp").unwrap(), ["o/..webp"]);
    assert_eq!(out("d/*", "o/{stem}_{stem}.png").unwrap(), ["o/a.b_a.b.png", "o/noext_noext.png"]);
    // A file name that is empty, `.` or `..`.
    let teach = "add an extension, e.g. --out \"out/{stem}.png\"";
    assert_eq!(
        out("d/..png", "o/{stem}").unwrap_err(),
        format!("--out \"o/{{stem}}\": for d/..png the file name would be \".\"; {teach}")
    );
    assert_eq!(
        out("d/...png", "o/{stem}").unwrap_err(),
        format!("--out \"o/{{stem}}\": for d/...png the file name would be \"..\"; {teach}")
    );
    assert_eq!(
        out("d/noext", "o/").unwrap_err(),
        format!("--out \"o/\": for d/noext the file name would be \"\"; {teach}")
    );
    // `\` in --out is a separator.
    assert_eq!(out("d/noext", "o\\{stem}.png").unwrap(), ["o/noext.png"]);
}

#[test]
fn m1b_batch_unsupported_ext_up_front() {
    let r = root("ext");
    put(&r, "pages/a.png", "lines");
    script(&r, "load(input()) | save(output())");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/{stem}.gif"]);
    refused(
        &c,
        "--out \"out/{stem}.gif\": out/a.gif: unsupported output extension '.gif' (supported: .png, .jpg, .jpeg, .webp)",
    );
}

#[test]
fn m1b_batch_save_only_output() {
    let r = root("save_rule");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "lines");
    let only = |path: &str, out: &str| {
        format!("{path}: in a batch each file may save only to its own output \"{out}\"; use | save(output())")
    };
    // A constant path: refused for every file except the one whose output it is.
    let (res, sum) = batch(&r, "load(input()) | save(\"out/a.png\")", "pages/*.png", Some("out/{stem}.png"));
    assert!(res[0].1.is_ok(), "{:?}", res[0].1);
    assert_eq!(err_of(&res[1].1), format!("error l1 c22: {}", only("out/a.png", "out/b.png")));
    assert_eq!(res[1].1.as_ref().unwrap_err().kind, ErrorKind::Script);
    assert_eq!(sum.line(), "batch 1 ok, 1 failed: pages/b.png");
    fs::remove_dir_all(r.join("out")).unwrap();
    // The input itself, and a differently-cased output.
    let (res, _) = batch(&r, "load(input()) | save(input())", "pages/*.png", Some("out/{stem}.png"));
    assert_eq!(err_of(&res[0].1), format!("error l1 c22: {}", only("pages/a.png", "out/a.png")));
    let (res, sum) = batch(&r, "load(input()) | save(\"OUT/a.png\")", "pages/a.png", Some("out/{stem}.png"));
    assert_eq!(err_of(&res[0].1), format!("error l1 c22: {}", only("OUT/a.png", "out/a.png")));
    assert_eq!(sum.exit_code(), 1);
    assert!(!r.join("out").exists());
    // Without --out, nothing may be saved; scripts that only check still run.
    let (res, _) = batch(&r, "load(input()) | save(output())", "pages/*.png", None);
    assert_eq!(err_of(&res[0].1), "error l1 c22: output() needs --out, e.g. --out \"out/{stem}.png\"");
    let (res, sum) = batch(&r, "load(input()) | save(\"x.png\")", "pages/*.png", None);
    let none = "error l1 c22: this batch has no --out, so the script cannot save; add --out \"out/{stem}.png\"";
    assert_eq!((err_of(&res[0].1), err_of(&res[1].1)), (none.to_string(), none.to_string()));
    assert_eq!(sum.line(), "batch 0 ok, 2 failed: pages/a.png pages/b.png");
    let (_, sum) = batch(&r, "load(input()) | check(size_eq(96, 96))", "pages/*.png", None);
    assert_eq!(sum.line(), "batch 2 ok, 0 failed");
    assert!(!r.join("x.png").exists());
    // `\` in a saved path is normalized before the comparison.
    let (res, _) = batch(&r, "load(input()) | save(\"out\\a.png\")", "pages/a.png", Some("out/{stem}.png"));
    assert!(res[0].1.is_ok(), "{:?}", res[0].1);
}

#[test]
fn m1b_input_output_outside_batch_errors() {
    let r = root("outside_batch");
    put(&r, "a.png", "lines");
    let sb = sb(&r);
    let lim = Limits::default();
    let e = |s: &str| eval(s, &sb, &lim).unwrap_err().to_string();
    assert_eq!(
        e("x = input()"),
        "error l1 c5: input() works only in a batch: pigment eval script.pig --each \"pages/*.png\""
    );
    assert_eq!(
        e("x = output()"),
        "error l1 c5: output() works only in a batch: pigment eval script.pig --each \"pages/*.png\" \
         --out \"out/{stem}.png\""
    );
    assert_eq!(e("input = 1"), "error l1 c1: 'input' is an op name; pick another variable name");
    assert_eq!(e("x = output"), "error l1 c5: 'output' is an op; call it: output()");
    assert_eq!(e("x = input(1)"), "error l1 c11: too many arguments; usage: input()");
    // In a batch, input() is the file and output() its --out path.
    let f = BatchFile { input: "a.png".into(), output: Some("o/a.png".into()) };
    let rep = Session::default().eval_file("load(input()) | save(output())", &sb, &lim, &f).unwrap();
    assert_eq!(rep.to_string(), "ok\n l1 load a.png 96x96\n wrote o/a.png 96x96\n");
    let f = BatchFile { output: None, ..f };
    let e = Session::default().eval_file("x = output()", &sb, &lim, &f).unwrap_err();
    assert_eq!(e.to_string(), "error l1 c5: output() needs --out, e.g. --out \"out/{stem}.png\"");
}

#[test]
fn m1b_batch_syntax_error_once() {
    let r = root("syntax");
    for n in ["a", "b", "c"] {
        put(&r, &format!("pages/{n}.png"), "lines");
    }
    script(&r, "img = load(input()\nimg | save(output())");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", "out/{stem}.png"]);
    assert_eq!(c.code, 1);
    assert_eq!(c.out.matches("error").count(), 1, "{}", c.out);
    assert!(c.out.starts_with("error l2 c1: ") && c.out.ends_with("\n(nothing written)\n"), "{}", c.out);
    assert_eq!(c.out.lines().count(), 2, "{}", c.out);
    assert!(!r.join("out").exists());
    // Decimals are a lexer error, reported once as well.
    script(&r, "load(input()) | levels(gamma=0.8)");
    let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png"]);
    assert_eq!((c.code, c.out.lines().count()), (1, 2), "{}", c.out);
}

#[test]
fn m1b_batch_sessions_independent() {
    let r = root("sessions");
    for n in ["a", "b", "c"] {
        put(&r, &format!("pages/{n}.png"), "lines");
    }
    let sb = sb(&r);
    let lim = Limits::default();
    let mut start = Session::default();
    start.eval("page = load(\"pages/a.png\")\ncolor(page, #ffffff) | name(\"paper\")", &sb, &lim).unwrap();
    let before = start.clone();
    let files = plan_batch(&sb, "pages/*.png", None, &lim).unwrap();
    let mut reports = Vec::new();
    let s = "img = load(input())\nlines(img) | name(\"ink\")\nx = paper";
    let sum = run_batch(s, &sb, &lim, &start, &files, |_, res| {
        reports.push(res.as_ref().unwrap().to_string());
        true
    })
    .unwrap();
    assert_eq!(sum.line(), "batch 3 ok, 0 failed");
    // Every file starts from the start session: it sees `paper`, never the `ink` of the file before.
    for rep in &reports {
        assert!(rep.contains(" l2 name ink ") && !rep.contains("replaces"), "{rep}");
    }
    assert_eq!(start, before);
    assert_eq!(start.mask_names(), ["paper"]);
}

#[test]
fn m1b_batch_file_vanishes_between_plan_and_run() {
    let r = root("vanish");
    for n in ["a", "b", "c"] {
        put(&r, &format!("pages/{n}.png"), "lines");
    }
    let (res, sum) = batch_with(
        &r,
        "load(input()) | save(output())",
        "pages/*.png",
        Some("out/{stem}.png"),
        &Limits::default(),
        |f| {
            if f.input == "pages/a.png" {
                fs::remove_file(r.join("pages/b.png")).unwrap();
            }
        },
    );
    assert!(res[0].1.is_ok() && res[2].1.is_ok());
    assert_eq!(err_of(&res[1].1), "error l1 c6: pages/b.png: not found");
    assert_eq!(res[1].1.as_ref().unwrap_err().kind, ErrorKind::Io);
    assert_eq!((sum.line(), sum.exit_code()), ("batch 2 ok, 1 failed: pages/b.png".to_string(), 1));
    assert!(r.join("out/a.png").exists() && r.join("out/c.png").exists() && !r.join("out/b.png").exists());
}

#[test]
fn m1b_batch_output_symlink_swapped_mid_batch() {
    let base = root("swap");
    let (r, outside) = (base.join("root"), base.join("outside"));
    fs::create_dir_all(&outside).unwrap();
    for n in ["a", "b", "c"] {
        put(&r, &format!("pages/{n}.png"), "lines");
    }
    let mut linked = true;
    let (res, sum) = batch_with(
        &r,
        "load(input()) | save(output())",
        "pages/*.png",
        Some("o/{stem}.png"),
        &Limits::default(),
        |f| {
            // After the first file, `o` becomes a link out of the root; after the second, it is put back.
            if f.input == "pages/a.png" {
                fs::rename(r.join("o"), r.join("o_old")).unwrap();
                linked = link_dir(&r.join("o"), &outside);
            } else if f.input == "pages/b.png" {
                unlink_dir(&r.join("o"));
                fs::rename(r.join("o_old"), r.join("o")).unwrap();
            }
        },
    );
    assert!(linked, "cannot create a directory link");
    assert!(res[0].1.is_ok() && res[2].1.is_ok(), "{res:?}");
    assert_eq!(err_of(&res[1].1), "error l1 c22: o/b.png: outside the allowed roots");
    assert_eq!(sum.line(), "batch 2 ok, 1 failed: pages/b.png");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "nothing may be written through the link");
    assert!(r.join("o/a.png").exists() && r.join("o/c.png").exists());
}

#[test]
fn m1b_batch_threads_same_stdout() {
    let r = root("threads");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "flats");
    put(&r, "pages/c.png", "gradient");
    script(
        &r,
        "page = load(input())\npage | resize(w=211) | blur(150) | sharpen(150) | levels(gamma=80) | save(output())",
    );
    let mut runs = Vec::new();
    for t in ["1", "16"] {
        let out = format!("out{t}/{{stem}}.png");
        let c = cli(&r, &["eval", "s.pig", "--each", "pages/*.png", "--out", &out, "--threads", t]);
        assert_eq!(c.code, 0, "{}", c.out);
        let files: Vec<Vec<u8>> =
            ["a", "b", "c"].iter().map(|n| fs::read(r.join(format!("out{t}/{n}.png"))).unwrap()).collect();
        runs.push((c.out.replace(&format!("out{t}/"), "out/"), files));
    }
    assert_eq!(runs[0], runs[1]);
    assert!(!runs[0].0.contains("thread"), "{}", runs[0].0);
}

#[test]
fn m1b_batch_budget_per_file() {
    let r = root("budget");
    for n in ["a", "b", "c"] {
        put(&r, &format!("pages/{n}.png"), "lines");
    }
    // One file holds its 96x96 image (36,864 B) plus the PNG encode scratch (17 B/px + 1 MiB):
    // 1,242,112 B at the peak, about 62% of 2,000,000.
    let s = "img = load(input())\nimg | save(output())";
    let lim = Limits { max_eval_bytes: 2_000_000, ..Limits::default() };
    let (_, sum) = batch_with(&r, s, "pages/*.png", Some("out/{stem}.png"), &lim, |_| {});
    assert_eq!(sum.line(), "batch 3 ok, 0 failed");
    let lim = Limits { max_eval_bytes: 1_200_000, ..Limits::default() };
    let (res, sum) = batch_with(&r, s, "pages/*.png", Some("out2/{stem}.png"), &lim, |_| {});
    assert_eq!(sum.ok, 0);
    assert!(err_of(&res[0].1).contains("(limit max_eval_bytes)"), "{:?}", res[0].1);
}

#[test]
fn m1b_cli_usage_errors() {
    let r = root("usage");
    put(&r, "pages/a.png", "lines");
    put(&r, "pages/b.png", "lines");
    script(&r, "load(input())");
    let run = |args: &[&str]| cli(&r, &[&["eval", "s.pig"], args].concat());
    usage(
        &run(&["--out", "out/{stem}.png"]),
        "--out works only with --each, e.g. --each \"pages/*.png\" --out \"out/{stem}.png\"",
    );
    usage(&run(&["--each", "pages/*.png", "--each", "x/*.png"]), "--each given twice");
    usage(&run(&["--each", "pages/*.png", "--out", "o/{stem}.png", "--out", "p/{stem}.png"]), "--out given twice");
    usage(&run(&["--threads", "2", "--threads", "2"]), "--threads given twice");
    for t in ["0", "17", "abc", "-1"] {
        usage(&run(&["--threads", t]), &format!("--threads must be 1..16, got {t}"));
    }
    usage(&run(&["--threads"]), "--threads needs a number 1..16");
    usage(&run(&["--each"]), "--each needs a pattern, e.g. --each \"pages/*.png\"");
    usage(&run(&["--each", "pages/*.png", "--out"]), "--out needs a path, e.g. --out \"out/{stem}.png\"");
    // An unquoted pattern that the shell expanded.
    let c = run(&["--each", "pages/a.png", "pages/b.png", "--out", "out/{stem}.png"]);
    usage(&c, "extra argument 'pages/b.png'; quote the --each pattern so the shell does not expand it");
    let c = cli(&r, &["eval", "--each", "pages/a.png", "pages/b.png", "s.pig"]);
    usage(&c, "extra argument 's.pig'; quote the --each pattern so the shell does not expand it");
    assert!(!r.join("out").exists());
    // --threads works without a batch too.
    let c = cli(&r, &["eval", "-e", "x = 1", "--threads", "3"]);
    assert_eq!((c.code, c.out.as_str()), (0, "ok\n"));
}
