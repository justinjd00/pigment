//! M1: masks, recolor, checks as contracts, strict rollback, named masks in a session.

use pigment::{BatchFile, ErrorKind, Limits, Sandbox, Session, eval};
use pigment_core::fixtures::{self, Rng};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn root(name: &str) -> PathBuf {
    let r = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("m1").join(name);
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

/// What the CLI prints for an error: the error and the disk state.
fn err_text(root: &Path, script: &str) -> String {
    let e = run(root, script).unwrap_err();
    format!("{e}\n{}", e.disk_state())
}

fn cli(root: &Path, args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_pigment")).args(args).current_dir(root).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned())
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

#[test]
fn m1_recolor_script_matches_golden() {
    let r = root("golden");
    let script = fs::read_to_string(repo().join("tests/scripts/m1_recolor.pig")).unwrap();
    let rep = run(&r, &script).unwrap();
    golden("m1_recolor.feedback", rep.to_string().as_bytes());
    golden("m1_recolor.png", &fs::read(r.join("out/face_recolored.png")).unwrap());
}

#[test]
fn m1_error_lists_count_bbox_first_coords() {
    let r = root("err_text");
    let s = "img = load(\"flats.png\")\n\
             img | recolor(bbox(0, 4, 4, 2), to=#000000) | check(unchanged_outside(bbox(0, 4, 2, 2))) | save(\"x.png\")";
    assert_eq!(
        err_text(&r, s),
        "error l2 c47: check unchanged_outside(bbox(0, 4, 2, 2)) failed: 4 px changed outside the mask in \
         2,4,2,2: 2,4 3,4 2,5 3,5\n  \
         hint: all of them are within 2 px of the mask (anti-aliasing halo?); try grow(2)\n\
         (nothing written)"
    );
    assert!(!r.join("x.png").exists());
}

#[test]
fn m1_every_failed_check_is_listed_and_exit_code_is_3() {
    let r = root("exit3");
    let s = "img = load(\"flats.png\")\n\
             house = palette(#000000, #ffffff)\n\
             img | recolor(bbox(0, 4, 4, 2), to=#000000)\n\
             \x20   | check(size_eq(64, 64), changed_max(4), palette_in(bbox(0, 4, 8, 1), house))\n\
             \x20   | save(\"x.png\")";
    let e = run(&r, s).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Check);
    assert_eq!(e.exit_code(), 3);
    assert_eq!(
        e.to_string(),
        "error l4 c7: check changed_max(4) failed: 8 px changed in 0,4,4,2; max is 4\n\
         check palette_in(bbox(0, 4, 8, 1), house) failed: 1 colour outside the palette on 4 px in 4,4,4,1: \
         #dc2828 x4 (nearest #ffffff, off 215)"
    );
    fs::write(r.join("s.pig"), s).unwrap();
    let (code, out) = cli(&r, &["eval", "s.pig"]);
    assert_eq!(code, 3);
    assert!(out.ends_with("(nothing written)\n"), "{out}");
}

#[test]
fn m1_no_file_written_on_rollback() {
    let r = root("nowrite");
    let s = "page = load(\"lines.png\")\n\
             page | save(\"a.png\")\n\
             page | crop(0, 0, 8, 8) | save(\"sub/b.png\")\n\
             page | recolor(lines(page), to=#ff0000) | check(changed_max(0)) | save(\"c.png\")";
    let e = run(&r, s).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Check);
    assert_eq!(e.disk_state(), "(nothing written)");
    for f in ["a.png", "sub", "c.png"] {
        assert!(!r.join(f).exists(), "{f} must not exist");
    }
}

#[test]
fn m1_failing_check_rolls_back_bit_identical() {
    let r = root("rollback");
    let sb = Sandbox::new(&[&r]).unwrap();
    let lim = Limits::default();
    let mut s = Session::default();
    s.eval("page = load(\"lines.png\")\nlines(page) | name(\"ink\")", &sb, &lim).unwrap();
    s.eval("page = load(\"lines.png\")\npage | save(\"keep.png\")", &sb, &lim).unwrap();
    let before_file = fs::read(r.join("keep.png")).unwrap();
    let before = s.clone();
    let failing = "page = load(\"lines.png\")\n\
                   color(page, #ffffff) | name(\"ink\")\n\
                   color(page, #000000) | name(\"other\")\n\
                   page | recolor(ink, to=#00ff00) | save(\"keep.png\")\n\
                   page | save(\"new.png\")\n\
                   page | recolor(ink, to=#00ff00) | check(no_new_colors())";
    let e = s.eval(failing, &sb, &lim).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Check, "{e}");
    assert_eq!(s, before, "session must be exactly as before the failed eval");
    assert_eq!(s.mask_names(), vec!["ink"]);
    assert_eq!(fs::read(r.join("keep.png")).unwrap(), before_file, "existing file must be bit-identical");
    assert!(!r.join("new.png").exists());
}

#[test]
fn m1_named_mask_persists_across_evals() {
    let r = root("session");
    let sb = Sandbox::new(&[&r]).unwrap();
    let lim = Limits::default();
    let mut s = Session::default();
    let rep = s.eval("page = load(\"lines.png\")\nlines(page) & bbox(28, 30, 40, 40) | name(\"features\")", &sb, &lim);
    assert!(rep.unwrap().to_string().contains(" l2 name features "));
    let rep = s
        .eval("page = load(\"lines.png\")\npage | recolor(features, to=#7a3b2e) | save(\"o.png\")", &sb, &lim)
        .unwrap();
    assert!(rep.to_string().contains(" l2 recolor features: "), "{rep}");
    // A fresh eval has no session masks.
    let e = run(&r, "x = features").unwrap_err();
    assert_eq!(e.to_string(), "error l1 c5: unknown name 'features'. defined: none yet");
    // Naming again replaces the session mask; the report says so.
    let rep = s.eval("page = load(\"lines.png\")\ncolor(page, #ffffff) | name(\"features\")", &sb, &lim).unwrap();
    assert!(rep.to_string().contains("(replaces the session mask)"), "{rep}");
    // Names follow the variable rules; a mask must fit the image it is used on.
    let e = s.eval("page = load(\"lines.png\")\nlines(page) | name(\"crop\")", &sb, &lim).unwrap_err();
    assert_eq!(e.to_string(), "error l2 c20: name: 'crop' is an op name; pick another name");
    let e = s.eval("page = load(\"lines.png\")\nlines(page) | name(\"9 lives\")", &sb, &lim).unwrap_err();
    assert!(e.to_string().contains("name: '9 lives' is not a valid name"), "{e}");
    let e = s.eval("img = load(\"flats.png\")\nimg | recolor(features, to=#000000)", &sb, &lim).unwrap_err();
    assert_eq!(e.to_string(), "error l2 c15: recolor: mask is 96x96 but the image is 64x64");
}

#[test]
fn m1_language_errors_teach_the_fix() {
    let r = root("lang");
    let pre = "page = load(\"lines.png\")\nm = lines(page)\n";
    let cases = [
        ("x = page & m", "error l3 c10: '&' needs masks, got image and mask"),
        ("x = -m", "error l3 c5: '-' before a name: use ~ to invert a mask, or a - b for a difference"),
        (
            "x = m | grow(1) & m",
            "error l3 c17: an operator after a pipe stage is ambiguous; use parentheses: (a | f()) & b",
        ),
        (
            "x = m & bbox(90, 90, 10, 10)",
            "error l3 c7: '&': bbox 90,90,10,10 is outside the 96x96 image (valid: x+w<=96, y+h<=96, w,h>=1)",
        ),
        (
            "x = m & color(load(\"flats.png\"), #000000)",
            "error l3 c7: '&' needs masks of the same size, got 96x96 and 64x64",
        ),
        (
            "page | check(unchanged_outside(m))",
            "error l3 c8: check: unchanged_outside compares the image with itself (nothing changed in this pipe); pass base=<the original image>",
        ),
        (
            "x = recolor(page, m, to=#ff0000)\nx | save(\"o.png\") | check(changed_max(0))",
            "error l4 c21: check: changed_max compares the image with itself (nothing changed in this pipe); pass base=<the original image>",
        ),
        ("check(page, size_eq(1, 1))", "error l3 c1: check size_eq(1, 1) failed: image is 96x96, expected 1x1"),
        ("x = grow(m, -1)", "error l3 c13: grow: n=-1 must be 0..=32768"),
        ("x = flood(page, 0, 0, conn=6)", "error l3 c28: flood: conn must be 4 or 8, got 6"),
        ("x = color(page, #000, tol=256)", "error l3 c27: color: tol=256 must be 0..=255"),
        ("x = palette()", "error l3 c5: palette: give at least one colour"),
        ("x = recolor(page, m, to=1)", "error l3 c25: recolor: to must be colour, got int"),
        ("x = check(m)", "error l3 c11: check: img must be image, got mask"),
    ];
    for (s, want) in cases {
        let got = run(&r, &format!("{pre}{s}")).unwrap_err().to_string();
        assert_eq!(got, want, "script: {s}");
    }
    // A check outside a pipe needs base= for checks that compare.
    let got = run(&r, &format!("{pre}x = recolor(page, m, to=#ff0000)\ncheck(x, unchanged_outside(m))")).unwrap_err();
    assert_eq!(
        got.to_string(),
        "error l4 c1: check: unchanged_outside needs a baseline: use check in a pipe (img | ... | check(...)) or pass base=<image>"
    );
    assert!(
        run(&r, &format!("{pre}x = recolor(page, m, to=#ff0000)\ncheck(x, unchanged_outside(m), base=page)")).is_ok()
    );
    // Negative numbers still work where ints are expected; `a - b` and `a -b` are differences.
    let e = run(&r, &format!("{pre}page | crop(-1, 0, 1, 1)")).unwrap_err();
    assert!(e.to_string().contains("crop: x=-1 must be 0..="), "{e}");
    assert!(run(&r, &format!("{pre}a = m - m\nb = m -m\nc = ~m & m + m")).is_ok());
}

#[test]
fn m1_operator_nesting_is_bounded() {
    let r = root("deep");
    let pre = "page = load(\"lines.png\")\nm = lines(page)\n";
    for s in [
        format!("x = m{}", " + m".repeat(3000)),
        format!("x = {}m", "~".repeat(3000)),
        format!("x = {}bbox(0,0,1,1)", "~".repeat(3000)),
        format!("x = m{}", " & ~m".repeat(3000)),
    ] {
        let e = run(&r, &format!("{pre}{s}")).unwrap_err().to_string();
        assert!(e.contains("limit max_depth"), "{e}");
    }
    // Right at the limit, through the binary's own main thread.
    let d = Limits::default().max_depth;
    for s in [format!("x = m{}", " + m".repeat(d - 1)), format!("x = {}bbox(0,0,1,1) & m", "~".repeat(d - 2))] {
        fs::write(r.join("deep.pig"), format!("{pre}{s}")).unwrap();
        let (code, out) = cli(&r, &["eval", "deep.pig"]);
        assert_eq!(code, 0, "{out}");
    }
}

#[test]
fn m1_feedback_lines() {
    let r = root("feedback");
    let rep = run(
        &r,
        "page = load(\"lines.png\")\n\
         eyes = lines(page) & bbox(28, 30, 40, 20) | grow(1)\n\
         none = color(page, #123456)\n\
         page | recolor(eyes, to=#7a3b2e) | check(unchanged_outside(eyes), palette_in(eyes, palette(#7a3b2e)))",
    )
    .unwrap();
    let text = rep.to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "ok");
    assert_eq!(lines[1], " l1 load lines.png 96x96");
    assert!(lines[2].starts_with(" l2 lines -> ") && lines[2].contains(" px in "), "{text}");
    assert!(lines[3].starts_with(" l2 grow 1 -> "), "{text}");
    assert_eq!(lines[4], " l3 color #123456 -> 0 px (empty)");
    assert!(lines[5].starts_with(" l4 recolor eyes: ") && lines[5].contains(" px changed in "), "{text}");
    assert_eq!(lines[6], " l4 check ok: unchanged_outside palette_in");
    assert_eq!(lines.len(), 7, "{text}");
}

/// Random scripts from grammar fragments and extreme values. None may panic.
#[test]
fn m1_fuzz_10k_scripts_no_panic() {
    let r = root("fuzz");
    let sb = Sandbox::new(&[&r]).unwrap();
    let lim = Limits { max_ops: 200, ..Limits::default() };
    // The kernels at their extremes first: each run ends in a result or an error, never a panic.
    for s in [
        "page | resize(1, 32768)",
        "page | resize(32768, 1)",
        "page | resize(w=9223372036854775807)",
        "page | crop(0, 0, 1, 1) | resize(h=32768)",
        "page | crop(0, 0, 1, 1) | resize(32768, 32768)",
        "page | crop(0, 0, 1, 1) | blur(2000) | sharpen(1000, 2000, 255)",
        "page | crop(0, 0, 96, 1) | blur(2000, bbox(95, 0, 1, 1)) | sharpen(1000, 30)",
        "page | crop(0, 0, 1, 96) | sharpen(amount=0, sigma=2000, mask=~all())",
        "page | composite(page, -2147483648, -2147483648)",
        "page | composite(page, 2147483648, 2147483648, opacity=0)",
        "page | composite(page, -95, 95, opacity=100, mask=~all())",
        "page | composite(crop(page, 0, 0, 1, 1), 95, 95)",
        "page | levels(in_lo=254, in_hi=255, gamma=10, out_lo=255, out_hi=0)",
        "page | levels(in_lo=0, in_hi=1, gamma=1000)",
        "page | levels(gamma=0.8)",
        "page | check(diff_vs(page, 255, 9223372036854775807))",
        "page | check(diff_vs(crop(page, 0, 0, 1, 1)))",
    ] {
        if let Err(e) = eval(&format!("page = load(\"lines.png\")\n{s}"), &sb, &lim) {
            assert!(!e.msg.is_empty(), "empty error for {s:?}");
        }
    }
    // 128 curve points, the most x can hold (one more pair is an error).
    for n in [128u32, 129] {
        let pts: Vec<String> = (0..n).map(|i| format!("{},{}", 2 * i, (i * 37) % 256)).collect();
        let s = format!("page = load(\"lines.png\")\npage | curves({})", pts.join(", "));
        assert_eq!(eval(&s, &sb, &lim).is_ok(), n == 128, "{n} points");
    }
    let mut rng = Rng::new(0xf022);
    let mut session = Session::default();
    let (mut ok, mut failed) = (0, 0);
    for i in 0..10_000 {
        let mut s = String::new();
        if rng.below(4) > 0 {
            s.push_str("page = load(\"lines.png\")\nm = lines(page)\nhouse = palette(#7a3b2e, #000)\n");
        }
        for _ in 0..1 + rng.below(4) {
            if rng.below(3) == 0 {
                s.push_str(pick(&mut rng, &["x = ", "m = ", "y = ", "page = ", "crop = "]));
            }
            s.push_str(&expr(&mut rng, 4));
            s.push('\n');
        }
        // Every fourth script runs as a batch file, half of them without --out.
        let res = match i % 4 {
            0 | 2 => session.eval(&s, &sb, &lim),
            1 => eval(&s, &sb, &lim),
            _ => {
                let output = (i % 8 == 3).then(|| "o.png".to_string());
                Session::default().eval_file(&s, &sb, &lim, &BatchFile { input: "lines.png".into(), output })
            }
        };
        match res {
            Ok(_) => ok += 1,
            Err(e) => {
                failed += 1;
                assert!(!e.msg.is_empty(), "empty error for {s:?}");
            }
        }
    }
    assert!(ok > 500 && failed > 500, "the generator should hit both paths: {ok} ok, {failed} failed");
}

const INTS: &[&str] = &[
    "0",
    "1",
    "2",
    "7",
    "48",
    "95",
    "96",
    "255",
    "256",
    "-1",
    "-7",
    "65535",
    "4294967295",
    "4294967296",
    "9223372036854775807",
    "-9223372036854775807",
    "99999999999999999999",
    "2147483648",
    "-2147483648",
    "0.8",
];
const OPS: &[&str] = &[
    "load",
    "crop",
    "save",
    "color",
    "alpha",
    "flood",
    "lines",
    "components",
    "grow",
    "shrink",
    "bbox",
    "all",
    "recolor",
    "palette_map",
    "palette",
    "name",
    "check",
    "unchanged_outside",
    "palette_in",
    "size_eq",
    "no_new_colors",
    "changed_max",
    "resize",
    "blur",
    "sharpen",
    "levels",
    "curves",
    "composite",
    "diff_vs",
    "input",
    "output",
    "fooo",
];
const PARAMS: &[&str] = &[
    "tol",
    "conn",
    "dark",
    "soft",
    "min",
    "max",
    "n",
    "to",
    "base",
    "mask",
    "x",
    "path",
    "quality",
    "w",
    "h",
    "sigma",
    "amount",
    "threshold",
    "in_lo",
    "in_hi",
    "gamma",
    "out_lo",
    "out_hi",
    "top",
    "y",
    "opacity",
    "ref",
    "points",
];

fn pick<'a>(rng: &mut Rng, xs: &[&'a str]) -> &'a str {
    xs[rng.below(xs.len() as u32) as usize]
}

fn expr(rng: &mut Rng, depth: u32) -> String {
    let leaf = |rng: &mut Rng| -> String {
        match rng.below(7) {
            0 | 1 => pick(rng, INTS).to_string(),
            2 => pick(rng, &["#000", "#7a3b2e", "#ffffffff", "#0000"]).to_string(),
            3 => pick(
                rng,
                &[
                    "\"lines.png\"",
                    "\"flats.png\"",
                    "\"o.png\"",
                    "\"sub/o.png\"",
                    "\"../x.png\"",
                    "\"ink\"",
                    "\"\"",
                    "\"o.jpg\"",
                    "\"o.webp\"",
                ],
            )
            .to_string(),
            _ => pick(rng, &["page", "m", "house", "x", "nope"]).to_string(),
        }
    };
    if depth == 0 {
        return leaf(rng);
    }
    match rng.below(9) {
        0 | 1 => leaf(rng),
        2..=4 => {
            let op = pick(rng, OPS);
            let args: Vec<String> = (0..rng.below(6))
                .map(|_| {
                    let v = expr(rng, depth - 1);
                    if rng.below(4) == 0 { format!("{}={v}", pick(rng, PARAMS)) } else { v }
                })
                .collect();
            format!("{op}({})", args.join(", "))
        }
        5 => format!("{} {} {}", expr(rng, depth - 1), pick(rng, &["&", "+", "-"]), expr(rng, depth - 1)),
        6 => format!("~{}", expr(rng, depth - 1)),
        7 => format!("({})", expr(rng, depth - 1)),
        _ => {
            let op = pick(rng, OPS);
            format!("{} | {op}({})", expr(rng, depth - 1), expr(rng, depth - 1))
        }
    }
}
