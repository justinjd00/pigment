//! Regression tests for the M1 adversarial review: shapes, memory budget, baselines, labels
//! and agent-facing text. Each test names the defect it guards against.

use pigment::{Image, Limits, Sandbox, Session, eval};
use pigment_core::fixtures;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn root(name: &str) -> PathBuf {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1h").join(name);
    let _ = fs::remove_dir_all(&r);
    fs::create_dir_all(&r).unwrap();
    for (n, _) in fixtures::all() {
        fs::copy(repo.join(format!("tests/fixtures/{n}.png")), r.join(format!("{n}.png"))).unwrap();
    }
    r
}

fn run_with(root: &Path, script: &str, limits: &Limits) -> Result<String, String> {
    eval(script, &Sandbox::new(&[root]).unwrap(), limits).map(|r| r.to_string()).map_err(|e| e.to_string())
}

fn run(root: &Path, script: &str) -> Result<String, String> {
    run_with(root, script, &Limits::default())
}

const PRE: &str = "img = load(\"lines.png\")\nm = lines(img)\nn = color(img, #ffffff)\n";

#[test]
fn shapes_do_not_compose_into_unbounded_work() {
    let r = root("shapes");
    // Doubling a shape used to double the work per line (exponential time).
    let e = run(&r, "a = all()\na = a + a").unwrap_err();
    assert_eq!(
        e,
        "error l2 c7: '+' between two masks without a size (bbox/all); give one a size first, e.g. bbox(...) & all(img)"
    );
    assert!(run(&r, &format!("{PRE}x = bbox(0, 0, 4, 4) & all(img) + bbox(8, 8, 4, 4)")).is_ok());
    let e = run(&r, "x = grow(bbox(0, 0, 4, 4))").unwrap_err();
    assert!(e.contains("grow: needs a mask with a size"), "{e}");
    // Inverting a shape thousands of times is a flag flip: no nesting, no stack growth.
    let start = Instant::now();
    let script = format!("{PRE}a = all()\n{}name(a, \"z\")\nimg | recolor(z & m, to=#000000)", "a = ~a\n".repeat(5000));
    let mut s = Session::default();
    let sb = Sandbox::new(&[&r]).unwrap();
    for _ in 0..5 {
        s.eval(&script, &sb, &Limits::default()).unwrap();
    }
    drop(s);
    assert!(start.elapsed().as_secs() < 30, "took {:?}", start.elapsed());
}

#[test]
fn named_shape_errors_point_at_the_use() {
    let r = root("shape_span");
    let sb = Sandbox::new(&[&r]).unwrap();
    let mut s = Session::default();
    s.eval("bbox(60, 60, 10, 10) | name(\"box\")", &sb, &Limits::default()).unwrap();
    let e = s.eval("img = load(\"flats.png\")\nimg | recolor(box, to=#000000)", &sb, &Limits::default()).unwrap_err();
    assert_eq!(
        e.to_string(),
        "error l2 c15: recolor: bbox 60,60,10,10 is outside the 64x64 image (valid: x+w<=64, y+h<=64, w,h>=1)"
    );
}

#[test]
fn budget_counts_every_live_mask() {
    let r = root("budget");
    // A 1024x1024 page, so the 1 MiB a PNG load reserves for its decoder is one mask's worth.
    let px = 1024 * 1024;
    let mut page = Image::filled(1024, 1024, [255, 255, 255, 255]);
    for y in 100..140 {
        for x in 100..900 {
            page.set_pixel(x, y, [0, 0, 0, 255]);
        }
    }
    fs::write(r.join("big.png"), pigment_io::encode_png(&page).unwrap()).unwrap();
    const PRE: &str = "img = load(\"big.png\")
m = lines(img)
n = color(img, #ffffff)
";
    // Image (4 px-bytes) + m + n = 6; the budget allows a few more masks only.
    let lim = Limits { max_eval_bytes: 4 * px + 6 * px, ..Limits::default() };
    assert!(run_with(&r, PRE, &lim).is_ok());
    // Masks held in check values used to be invisible to the budget.
    let script =
        format!("{PRE}{}", (0..8).map(|i| format!("c{i} = unchanged_outside(alpha(img))\n")).collect::<String>());
    let e = run_with(&r, &script, &lim).unwrap_err();
    assert!(e.contains("(limit max_eval_bytes)"), "{e}");
    // So were named masks whose variable was overwritten.
    let script =
        format!("{PRE}{}", (0..8).map(|i| format!("name(alpha(img), \"k{i}\")\nk{i} = 0\n")).collect::<String>());
    assert!(run_with(&r, &script, &lim).unwrap_err().contains("(limit max_eval_bytes)"));
    // And left operands while the right side is evaluated.
    let mut e = "m".to_string();
    for _ in 0..8 {
        e = format!("alpha(img) + ({e})");
    }
    assert!(run_with(&r, &format!("{PRE}x = {e}"), &lim).unwrap_err().contains("(limit max_eval_bytes)"));
    // Freed values give their budget back: the same work in separate statements fits.
    let script = format!("{PRE}{}", "x = alpha(img) + m\n".repeat(20));
    assert!(run_with(&r, &script, &lim).is_ok());
}

#[test]
fn check_baseline_is_only_the_enclosing_pipe() {
    let r = root("baseline");
    let s = "g = load(\"gradient.png\")\nf = load(\"flats.png\")\ng | recolor(color(check(f, changed_max(0)), #ffffff), to=#000)";
    let e = run(&r, s).unwrap_err();
    assert!(e.contains("check: changed_max needs a baseline"), "{e}");
    let e = run(&r, &format!("{PRE}check(img, unchanged_outside(m), base=img)")).unwrap_err();
    assert_eq!(e, "error l4 c1: check: unchanged_outside compares the image with itself (base= is the checked image)");
}

#[test]
fn labels_keep_parentheses_and_piped_inputs() {
    let r = root("labels");
    let out = run(
        &r,
        &format!(
            "{PRE}img | recolor(m & (n + m), to=#ff0000) | recolor(~(m + n), to=#00ff00) \
             | recolor((n | grow(1)) & m, to=#0000ff) | recolor(m & \"a\\\"b\" + m, to=#000000)"
        ),
    );
    let e = out.unwrap_err(); // the string operand is a type error; the labels before it are in no report
    assert!(e.contains("'&' needs masks, got mask and string"), "{e}");
    let out = run(&r, &format!("{PRE}img | recolor(m & (n + m), to=#ff0000) | recolor(~(m + n), to=#00ff00) | recolor((n | grow(1)) & m, to=#0000ff)")).unwrap();
    assert!(out.contains(" recolor m & (n + m): "), "{out}");
    assert!(out.contains(" recolor ~(m + n): "), "{out}");
    assert!(out.contains(" recolor (n | grow(1)) & m: "), "{out}");
    // A check made in a pipe names what was piped into it.
    let e = run(&r, &format!("{PRE}c = m | unchanged_outside()\nimg | recolor(n, to=#000000) | check(c)")).unwrap_err();
    assert!(e.contains("check unchanged_outside(m) failed: "), "{e}");
}

#[test]
fn piped_type_errors_point_at_the_stage_that_made_the_value() {
    let r = root("pipe_span");
    let e = run(&r, "img = load(\"lines.png\")\nimg | crop(0,0,10,10) | lines() | grow(1) | recolor(all(), to=#000)")
        .unwrap_err();
    assert_eq!(e, "error l2 c35: recolor: img must be image, got mask");
}

#[test]
fn checks_and_palettes_are_bounded() {
    let r = root("bounded");
    let lim = Limits { max_ops: 100, ..Limits::default() };
    let refs = vec!["c"; 200].join(", ");
    let e =
        run_with(&r, &format!("t = load(\"lines.png\")\nc = size_eq(96, 96)\nx = check(t, {refs})"), &lim).unwrap_err();
    assert!(e.contains("(limit max_ops)"), "{e}");
    let cols = vec!["#000"; 257].join(", ");
    let e = run(&r, &format!("p = palette({cols})")).unwrap_err();
    assert!(e.contains("palette: at most 256 colours, got 257"), "{e}");
}

#[test]
fn agent_text_is_short_and_teaches() {
    let r = root("text");
    let cases = [
        ("x = alpha(load(\"flats.png\"), min=200, max=100)", "error l1 c34: alpha: min=200 must be <= max=100"),
        ("x = no_new_colors", "error l1 c5: 'no_new_colors' is an op; call it: no_new_colors()"),
        ("x = components", "error l1 c5: 'components' is an op; call it: components(mask, min=1, [max], conn=8)"),
        (
            "x = check(load(\"lines.png\"), checks=1)",
            "error l1 c30: check: 'checks' are given by position, not by name; usage: check(img, checks..., [base])",
        ),
    ];
    for (s, want) in cases {
        assert_eq!(run(&r, s).unwrap_err(), want, "script: {s}");
    }
    let long = "b".repeat(100_000);
    for s in [format!("x = 1 \"{long}\""), format!("x = {long}(1)"), format!("x = #{long}"), format!("x = {long}")] {
        let e = run(&r, &s).unwrap_err();
        // The unknown-op error lists every op name (31 since M1b's input/output).
        assert!(e.len() < 330, "{} bytes: {}", e.len(), &e[..100]);
    }
    let many: String = (0..50).map(|i| format!("v{i} = 1\n")).collect();
    let e = run(&r, &format!("{many}x = nope")).unwrap_err();
    assert!(e.ends_with("and 30 more"), "{e}");
}
