//! Filesystem sandbox: every escape route must be refused.

use pigment_io::Sandbox;
use std::fs;
use std::path::PathBuf;

/// A fresh directory `<tmp>/<name>/root` plus a sibling `<tmp>/<name>/outside`.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("sbx").join(name);
    let _ = fs::remove_dir_all(&base);
    let (root, outside) = (base.join("root"), base.join("outside"));
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(root.join("in.txt"), b"in").unwrap();
    fs::write(outside.join("secret.txt"), b"secret").unwrap();
    (root, outside)
}

fn refuses(r: Result<impl std::fmt::Debug, String>, needle: &str) {
    match r {
        Ok(v) => panic!("expected refusal containing '{needle}', got Ok({v:?})"),
        Err(e) => assert!(e.contains(needle), "error '{e}' should contain '{needle}'"),
    }
}

#[test]
fn sbx_reads_inside_root() {
    let (root, _) = setup("inside");
    let sb = Sandbox::new(&[&root]).unwrap();
    assert_eq!(sb.read_file("in.txt", 100, "test").unwrap(), b"in");
}

#[test]
fn sbx_dotdot() {
    let (root, _) = setup("dotdot");
    let sb = Sandbox::new(&[&root]).unwrap();
    refuses(sb.read_file("../outside/secret.txt", 100, "test"), "'..' is not allowed");
    refuses(sb.read_file("sub/../../outside/secret.txt", 100, "test"), "'..' is not allowed");
    refuses(sb.check_write("../outside/x.png"), "'..' is not allowed");
}

#[test]
fn sbx_absolute_path_outside() {
    let (root, outside) = setup("absolute");
    let sb = Sandbox::new(&[&root]).unwrap();
    let p = outside.join("secret.txt");
    refuses(sb.read_file(p.to_str().unwrap(), 100, "test"), "outside the allowed roots");
    let inside = root.join("in.txt");
    assert!(sb.read_file(inside.to_str().unwrap(), 100, "test").is_ok());
}

#[test]
fn sbx_write_outside_root() {
    let (root, outside) = setup("write_outside");
    let sb = Sandbox::new(&[&root]).unwrap();
    let target = outside.join("new.png");
    refuses(sb.write_file_atomic(target.to_str().unwrap(), b"x"), "outside the allowed roots");
    assert!(!target.exists());
    sb.write_file_atomic("deep/er/new.bin", b"ok").unwrap();
    assert_eq!(fs::read(root.join("deep/er/new.bin")).unwrap(), b"ok");
}

#[test]
fn sbx_symlink_out() {
    let (root, outside) = setup("symlink");
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, root.join("link")).is_ok()
        && std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("file_link")).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, root.join("link")).is_ok()
        && std::os::windows::fs::symlink_file(outside.join("secret.txt"), root.join("file_link")).is_ok();
    if !made {
        eprintln!("skipping: cannot create symlinks here (Windows without developer mode)");
        return;
    }
    let sb = Sandbox::new(&[&root]).unwrap();
    refuses(sb.read_file("link/secret.txt", 100, "test"), "outside the allowed roots");
    refuses(sb.read_file("file_link", 100, "test"), "outside the allowed roots");
    refuses(sb.check_write("link/new.png"), "outside the allowed roots");
    refuses(sb.check_write("file_link"), "symlink");
}

#[cfg(windows)]
#[test]
fn sbx_junction_out() {
    let (root, outside) = setup("junction");
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(root.join("jn"))
        .arg(&outside)
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(ok, "mklink /J failed");
    let sb = Sandbox::new(&[&root]).unwrap();
    refuses(sb.read_file("jn/secret.txt", 100, "test"), "outside the allowed roots");
    refuses(sb.check_write("jn/new.png"), "outside the allowed roots");
}

#[test]
fn sbx_ads_stream() {
    let (root, _) = setup("ads");
    let sb = Sandbox::new(&[&root]).unwrap();
    refuses(sb.check_write("in.txt:hidden"), "':' is not allowed");
    refuses(sb.read_file("in.txt:$DATA", 100, "test"), "':' is not allowed");
}

#[test]
fn sbx_reserved_names() {
    let (root, _) = setup("reserved");
    let sb = Sandbox::new(&[&root]).unwrap();
    for n in ["CON", "nul.png", "out/COM1.png", "Lpt3.txt"] {
        refuses(sb.check_write(n), "reserved device name");
    }
}

#[test]
fn sbx_case_insensitive_root() {
    let (root, _) = setup("CaseRoot");
    if cfg!(windows) {
        let lower = PathBuf::from(root.to_str().unwrap().to_lowercase());
        let sb = Sandbox::new(&[&lower]).unwrap();
        assert_eq!(sb.read_file("IN.TXT", 100, "test").unwrap(), b"in");
        let upper_abs = root.join("in.txt").to_str().unwrap().to_uppercase();
        assert_eq!(sb.read_file(&upper_abs, 100, "test").unwrap(), b"in");
    } else {
        // Case matters on Linux: a differently cased path is a different (missing) file.
        let sb = Sandbox::new(&[&root]).unwrap();
        assert!(sb.read_file("IN.TXT", 100, "test").is_err());
    }
}

#[test]
fn sbx_multiple_roots() {
    let (root, outside) = setup("multi");
    let sb = Sandbox::new(&[&root, &outside]).unwrap();
    let p = outside.join("secret.txt");
    assert_eq!(sb.read_file(p.to_str().unwrap(), 100, "test").unwrap(), b"secret");
}

#[test]
fn sbx_atomic_write_leaves_no_temp() {
    let (root, _) = setup("atomic");
    let sb = Sandbox::new(&[&root]).unwrap();
    sb.write_file_atomic("a.bin", b"one").unwrap();
    sb.write_file_atomic("a.bin", b"two").unwrap();
    assert_eq!(fs::read(root.join("a.bin")).unwrap(), b"two");
    let names: Vec<_> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(!names.iter().any(|n| n.to_string_lossy().ends_with(".pigment-tmp")), "{names:?}");
}

#[test]
fn sbx_check_write_creates_nothing() {
    let (root, _) = setup("checkonly");
    let sb = Sandbox::new(&[&root]).unwrap();
    sb.check_write("new/dir/x.png").unwrap();
    assert!(!root.join("new").exists());
}

#[test]
fn sbx_unc_device_and_verbatim_paths_refused_without_io() {
    let (root, _) = setup("unc");
    let sb = Sandbox::new(&[&root]).unwrap();
    let start = std::time::Instant::now();
    for p in [
        r"\192.0.2.1\share\x.png",
        "//192.0.2.1/share/x.png",
        r"\?\C:\x.png",
        "//?/C:/x.png",
        r"\.\pipe\x",
        r"\?\UNC\192.0.2.1\share\x.png",
    ] {
        assert!(sb.read_file(p, 100, "test").is_err(), "read {p}");
        assert!(sb.check_write(p).is_err(), "write {p}");
    }
    // No network round-trip: every refusal happens before the filesystem is touched.
    assert!(start.elapsed().as_millis() < 1000, "took {:?}", start.elapsed());
    let escaped = root.parent().unwrap().join("escaped.png");
    let verbatim = format!(r"\?\{}\a/../../escaped.png", root.display());
    assert!(sb.write_file_atomic(&verbatim, b"x").is_err());
    assert!(!escaped.exists());
}

#[test]
fn sbx_trailing_dot_or_space_refused() {
    let (root, _) = setup("trailing");
    let sb = Sandbox::new(&[&root]).unwrap();
    for p in ["out./a.png", "sub /x.png", "a.png.", "x.png "] {
        refuses(sb.check_write(p), "may not end in '.' or ' '");
    }
}

#[test]
fn sbx_parent_is_a_file() {
    let (root, _) = setup("parent_file");
    let sb = Sandbox::new(&[&root]).unwrap();
    refuses(sb.check_write("in.txt/x.png"), "a parent is a file");
    refuses(sb.check_write("in.txt/deeper/x.png"), "a parent is a file");
}

#[test]
fn sbx_backslash_is_a_separator_everywhere() {
    let (root, _) = setup("backslash");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub/f.txt"), b"f").unwrap();
    let sb = Sandbox::new(&[&root]).unwrap();
    assert_eq!(sb.read_file(r"sub\f.txt", 100, "test").unwrap(), b"f");
    sb.write_file_atomic(r"sub\g.txt", b"g").unwrap();
    assert_eq!(fs::read(root.join("sub/g.txt")).unwrap(), b"g");
}

#[test]
fn sbx_errors_are_fixed_english() {
    let (root, _) = setup("english");
    let sb = Sandbox::new(&[&root]).unwrap();
    assert_eq!(sb.read_file("missing.txt", 100, "test").unwrap_err(), "missing.txt: not found");
    fs::create_dir_all(root.join("d")).unwrap();
    assert_eq!(sb.read_file("d", 100, "test").unwrap_err(), "d: not a file");
    assert_eq!(sb.read_file("in.txt", 1, "max_x").unwrap_err(), "in.txt: file is 2 bytes; max is 1 (limit max_x)");
}

#[test]
fn sbx_staged_write_is_invisible_until_commit() {
    let (root, _) = setup("staged");
    let sb = Sandbox::new(&[&root]).unwrap();
    let staged = sb.stage_write("a.bin", b"one").unwrap();
    assert!(!root.join("a.bin").exists());
    drop(staged);
    let names: Vec<_> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 1, "only in.txt may remain: {names:?}");
    sb.stage_write("a.bin", b"two").unwrap().commit().unwrap();
    assert_eq!(fs::read(root.join("a.bin")).unwrap(), b"two");
}
