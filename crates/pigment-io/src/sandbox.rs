use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

/// Confines all file access to a set of allowed root directories.
///
/// Relative script paths resolve against the first root. Every path is canonicalized
/// (symlinks and junctions resolved) and then compared component by component with the
/// canonical roots, case-insensitively on Windows.
///
/// Known limit: a path is checked and then opened, so a process that swaps a directory
/// for a symlink between the two steps can still race the check (TOCTOU). Writes narrow
/// the window by going through a fresh temp file in the already-checked directory.
#[derive(Clone, Debug)]
pub struct Sandbox {
    roots: Vec<PathBuf>,
}

impl Sandbox {
    /// Creates a sandbox. Each root must be an existing directory.
    pub fn new<P: AsRef<Path>>(roots: &[P]) -> Result<Sandbox, String> {
        if roots.is_empty() {
            return Err("no root directory allowed; pass --root <dir>".into());
        }
        let mut canon = Vec::new();
        for r in roots {
            let r = r.as_ref();
            let c = dunce::canonicalize(r).map_err(|e| format!("root {}: {e}", r.display()))?;
            if !c.is_dir() {
                return Err(format!("root {} is not a directory", r.display()));
            }
            canon.push(c);
        }
        Ok(Sandbox { roots: canon })
    }

    /// The canonical roots; the first one is the base for relative paths.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Resolves an existing file for reading.
    pub fn resolve_read(&self, path: &str) -> Result<PathBuf, String> {
        let full = self.join(path)?;
        let c = dunce::canonicalize(&full).map_err(|e| format!("{path}: {e}"))?;
        self.ensure_inside(path, &c)?;
        Ok(c)
    }

    /// Checks that `path` may be written, without touching the filesystem.
    pub fn check_write(&self, path: &str) -> Result<(), String> {
        self.write_target(path, false).map(|_| ())
    }

    /// Resolves a file for writing, creating missing parent directories inside the root.
    /// The file itself must not be a symlink or a directory.
    pub fn resolve_write(&self, path: &str) -> Result<PathBuf, String> {
        self.write_target(path, true)
    }

    fn write_target(&self, path: &str, create_dirs: bool) -> Result<PathBuf, String> {
        let full = self.join(path)?;
        let name = full.file_name().ok_or_else(|| format!("{path}: not a file name"))?.to_owned();
        let parent = full.parent().ok_or_else(|| format!("{path}: no parent directory"))?;
        // Find the nearest existing ancestor; everything below it is plain names (checked by join).
        let mut existing = parent.to_path_buf();
        let mut missing = Vec::new();
        while !existing.exists() {
            missing.push(existing.file_name().ok_or_else(|| format!("{path}: bad path"))?.to_owned());
            existing = existing.parent().ok_or_else(|| format!("{path}: bad path"))?.to_path_buf();
        }
        let mut dir = dunce::canonicalize(&existing).map_err(|e| format!("{path}: {e}"))?;
        self.ensure_inside(path, &dir)?;
        for m in missing.iter().rev() {
            dir.push(m);
        }
        if create_dirs {
            fs::create_dir_all(&dir).map_err(|e| format!("{path}: {e}"))?;
        }
        let target = dir.join(name);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                return Err(format!("{path}: refusing to write through a symlink"));
            }
            if meta.is_dir() {
                return Err(format!("{path}: is a directory"));
            }
        }
        Ok(target)
    }

    /// Reads a file of at most `max_bytes` bytes.
    pub fn read_file(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
        let p = self.resolve_read(path)?;
        let len = fs::metadata(&p).map_err(|e| format!("{path}: {e}"))?.len();
        if len > max_bytes {
            return Err(format!("{path}: file is {len} bytes; max is {max_bytes} (limit max_file_bytes)"));
        }
        let mut buf = Vec::with_capacity(len as usize);
        File::open(&p).and_then(|f| f.take(max_bytes + 1).read_to_end(&mut buf)).map_err(|e| format!("{path}: {e}"))?;
        if buf.len() as u64 > max_bytes {
            return Err(format!("{path}: file grew past {max_bytes} bytes while reading"));
        }
        Ok(buf)
    }

    /// Writes `bytes` to `path` atomically: a temp file in the same directory, then rename.
    pub fn write_file_atomic(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let target = self.resolve_write(path)?;
        let mut tmp_name = target.file_name().unwrap_or_default().to_owned();
        tmp_name.push(".pigment-tmp");
        let tmp = target.with_file_name(tmp_name);
        let _ = fs::remove_file(&tmp); // stale leftover from a crash
        let res = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()))
            .and_then(|_| fs::rename(&tmp, &target));
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp);
            return Err(format!("{path}: {e}"));
        }
        Ok(())
    }

    /// Validates a script path and joins it onto the base root.
    fn join(&self, path: &str) -> Result<PathBuf, String> {
        if path.is_empty() {
            return Err("empty path".into());
        }
        let p = Path::new(path);
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    return Err(format!("{path}: '..' is not allowed; paths stay inside the root"));
                }
                Component::Normal(n) => {
                    let n = n.to_string_lossy();
                    if n.contains(':') {
                        return Err(format!("{path}: ':' is not allowed in a file name"));
                    }
                    if is_reserved_name(&n) {
                        return Err(format!("{path}: '{n}' is a reserved device name"));
                    }
                }
                Component::Prefix(_) if !p.has_root() => {
                    return Err(format!("{path}: drive-relative paths are not allowed"));
                }
                _ => {}
            }
        }
        Ok(self.roots[0].join(p))
    }

    fn ensure_inside(&self, path: &str, canonical: &Path) -> Result<(), String> {
        if self.roots.iter().any(|r| is_within(canonical, r)) {
            Ok(())
        } else {
            Err(format!("{path}: outside the allowed roots"))
        }
    }
}

/// Component-wise prefix test, case-insensitive on Windows.
fn is_within(path: &Path, root: &Path) -> bool {
    let norm = |c: Component| {
        let s = c.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    let mut pc = path.components();
    root.components().all(|rc| pc.next().is_some_and(|c| norm(c) == norm(rc)))
}

/// Windows device names, rejected on every OS so scripts behave the same everywhere.
fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names() {
        for n in ["CON", "con.png", "Nul", "COM1.txt", "lpt9", "aux "] {
            assert!(is_reserved_name(n), "{n}");
        }
        for n in ["console.png", "COM0", "COM10", "nullable", "page.png"] {
            assert!(!is_reserved_name(n), "{n}");
        }
    }
}
