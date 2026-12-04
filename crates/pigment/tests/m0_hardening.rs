//! Regression tests for the M0 adversarial review: transactions, nesting, paths, limits,
//! and CLI edge cases. Each test names the defect it guards against.

use pigment::{Limits, Sandbox, eval};
use pigment_core::fixtures;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m0h").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    for (n, _) in fixtures::all() {
        fs::copy(repo().join(format!("tests/fixtures/{n}.png")), r.join(format!("{n}.png"))).unwrap();
    }
    r
}

fn run(root: &Path, script: &str) -> Result<pigment::Report, pigment::Error> {
    eval(script, &Sandbox::new(&[root]).unwrap(), &Limits::default())
}

/// Every file below `root` except the fixtures, as sorted relative paths.
fn extra_files(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                out.push(format!("{rel}/"));
                walk(&p, base, out);
            } else if !["lines.png", "flats.png", "gradient.png"].contains(&rel.as_str()) {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn cli(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> (i32, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pigment"))
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.unwrap_or_default()).unwrap();
    let o = child.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned())
}

#[test]
fn deep_nesting_is_a_script_error_not_a_stack_overflow() {
    let r = root("deep");
    let parens = format!("{}1{}", "(".repeat(3000), ")".repeat(3000));
    let e = run(&r, &parens).unwrap_err().to_string();
    assert!(e.contains("limit max_depth"), "{e}");
    let chain = format!("load(\"lines.png\"){}", " | crop(0,0,1,1)".repeat(2000));
    let e = run(&r, &chain).unwrap_err().to_string();
    assert!(e.contains("limit max_depth"), "{e}");
    let calls = format!("{}load(\"lines.png\"){}", "crop(".repeat(3000), ",0,0,1,1)".repeat(3000));
    assert!(run(&r, &calls).unwrap_err().to_string().contains("limit max_depth"));
}

#[test]
fn nesting_at_the_limit_runs_on_the_cli_main_thread() {
    // The binary's main thread has the smallest stack (1 MiB on Windows). Scripts right at
    // max_depth must still evaluate there, in debug builds too.
    let r = root("deep_ok");
    let d = Limits::default().max_depth;
    let chain = format!("load(\"lines.png\"){}", " | crop(0,0,1,1)".repeat(d - 1));
    assert_eq!(cli(&r, &["eval", "-e", &chain], None).0, 0);
    let parens = format!("x = {}load(\"lines.png\"){}", "(".repeat(d - 1), ")".repeat(d - 1));
    assert_eq!(cli(&r, &["eval", "-e", &parens], None).0, 0);
}

#[test]
fn saving_a_file_and_a_path_below_it_fails_before_writing() {
    let r = root("file_vs_dir");
    fs::write(r.join("a.png"), b"OLD").unwrap();
    let e = run(&r, "x = load(\"lines.png\")\nx | save(\"b.png\")\nx | save(\"b.png/c.png\")").unwrap_err();
    assert_eq!(e.to_string(), "error l3 c10: b.png/c.png needs b.png to be a directory, but it is saved as a file");
    let e = run(&r, "x = load(\"lines.png\")\nx | save(\"d/e.png\")\nx | save(\"d\")").unwrap_err();
    assert!(e.to_string().contains("d/e.png needs d to be a directory"), "{e}");
    // An existing file used as a directory is caught at save() time too.
    let e = run(&r, "x = load(\"lines.png\")\nx | save(\"out.png\")\nx | save(\"a.png/x.png\")").unwrap_err();
    assert!(e.to_string().contains("a parent is a file"), "{e}");
    assert_eq!(fs::read(r.join("a.png")).unwrap(), b"OLD", "existing file must be untouched");
    assert_eq!(extra_files(&r), vec!["a.png"]);
}

#[test]
fn saving_the_same_file_twice_is_an_error() {
    let r = root("dup");
    let e = run(&r, "x = load(\"lines.png\")\nx | save(\"O.png\")\nx | save(\"o.png\")").unwrap_err();
    assert_eq!(e.to_string(), "error l3 c10: o.png is already saved at l2; save each file once");
    let e = run(&r, "x = load(\"lines.png\")\nx | save(\"o.png\")\nx | save(\"./o.png\")").unwrap_err();
    assert!(e.to_string().contains("already saved at l2"), "{e}");
    assert!(extra_files(&r).is_empty());
}

#[test]
fn loading_a_file_saved_earlier_in_the_same_eval_is_an_error() {
    let r = root("load_pending");
    let e = run(&r, "a = load(\"lines.png\")\na | save(\"t.png\")\nb = load(\"t.png\")").unwrap_err();
    assert_eq!(
        e.to_string(),
        "error l3 c10: t.png is saved at l2 of this eval and not written yet; use that image's variable instead"
    );
}

#[test]
fn backslash_paths_mean_the_same_file_for_load_and_save() {
    let r = root("backslash");
    fs::create_dir_all(r.join("sub")).unwrap();
    fs::copy(r.join("lines.png"), r.join("sub/lines.png")).unwrap();
    let rep = run(&r, r#"load("sub\\lines.png") | crop(0,0,2,2) | save("sub\\o.png")"#).unwrap();
    assert_eq!(rep.to_string(), "ok\n l1 load sub/lines.png 96x96\n l1 crop 96x96 -> 0,0,2,2\n wrote sub/o.png 2x2\n");
    assert!(r.join("sub/o.png").is_file());
}

#[test]
fn missing_file_error_is_exact_and_english() {
    let r = root("missing");
    let e = run(&r, "load(\"missing.png\")").unwrap_err();
    assert_eq!(format!("{e}\n{}", e.disk_state()), "error l1 c6: missing.png: not found\n(nothing written)");
}

#[test]
fn eval_memory_budget_counts_each_image_once() {
    let r = root("budget");
    let sb = Sandbox::new(&[&r]).unwrap();
    let one = 96 * 96 * 4;
    // A load also reserves the PNG decoder's scratch and the file bytes while it runs.
    let file = fs::read(r.join("lines.png")).unwrap();
    let load = pigment_io::peek_header(&file).unwrap().scratch_bytes + file.len() as u64;
    let limits = Limits { max_eval_bytes: 2 * one + one / 2 + load, ..Limits::default() };
    // Names share one image: no copies are counted.
    eval("a = load(\"lines.png\")\nb = a\nc = b\nd = load(\"lines.png\")", &sb, &limits).unwrap();
    let e =
        eval("a = load(\"lines.png\")\nb = load(\"lines.png\")\nc = load(\"lines.png\")", &sb, &limits).unwrap_err();
    assert!(e.to_string().starts_with("error l3 c5: load: this eval would hold"), "{e}");
    assert!(e.to_string().contains("(limit max_eval_bytes)"), "{e}");
}

#[test]
fn utf8_bom_is_ignored() {
    let r = root("bom");
    assert!(run(&r, "\u{feff}load(\"lines.png\")").is_ok());
}

#[test]
fn oversized_scripts_fail_the_same_way_from_every_source() {
    let r = root("oversize");
    let max = Limits::default().max_script_bytes;
    let mut big = format!("# {}", "a".repeat(max - 3)).into_bytes();
    big.extend_from_slice("é".as_bytes()); // the cut at max+1 lands inside this character
    fs::write(r.join("big.pig"), &big).unwrap();
    let want = format!("error: script is more than {max} bytes (limit max_script_bytes)\n(nothing written)\n");
    assert_eq!(cli(&r, &["eval", "big.pig"], None), (1, want.clone()));
    assert_eq!(cli(&r, &["eval", "-"], Some(&big)), (1, want.clone()));
    // -e cannot carry 256 KiB on Windows (32 KiB command line), so check the library entry point.
    let e = run(&r, &String::from_utf8(big).unwrap()).unwrap_err();
    assert_eq!(
        format!(
            "{e}
{}
",
            e.disk_state()
        ),
        want
    );
    fs::write(r.join("bad.pig"), b"load(\"lines.png\")\xff").unwrap();
    let (code, out) = cli(&r, &["eval", "bad.pig"], None);
    assert_eq!((code, out.as_str()), (1, "error: script is not UTF-8 (bad byte at offset 17)\n(nothing written)\n"));
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;
    let r = root("argv");
    let o = Command::new(env!("CARGO_BIN_EXE_pigment"))
        .arg("eval")
        .arg(std::ffi::OsStr::from_bytes(b"\xff.pig"))
        .current_dir(&r)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}
