use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};

/// Confines all file access to a set of allowed root directories.
///
/// Script paths use `/` (a `\` is read as `/` on every OS). Relative paths resolve against the
/// first root; absolute paths must be plain local paths (`/x/y` or `C:/x/y`). UNC, device and
/// verbatim (`\\?\`) paths are refused before any filesystem call, so no path can reach the
/// network. Every path is canonicalized (symlinks and junctions resolved) and compared
/// component by component with the canonical roots.
///
/// Known limit: a path is checked and then opened, so a process that swaps a directory for a
/// symlink between the two steps can still race the check (TOCTOU). Writes narrow the window
/// by going through a fresh temp file in the already-checked directory.
#[derive(Clone, Debug)]
pub struct Sandbox {
    roots: Vec<PathBuf>,
}

/// A file written to a temp name next to its target, waiting for [`StagedWrite::commit`].
/// Dropping it without committing deletes the temp file and the directories it created
/// (those still empty). Drop several in reverse order of staging.
#[derive(Debug)]
pub struct StagedWrite {
    tmp: Option<PathBuf>,
    target: PathBuf,
    path: String,
    /// Directories this write created, outermost first.
    created: Vec<PathBuf>,
}

impl StagedWrite {
    /// Renames the temp file onto the target.
    pub fn commit(mut self) -> Result<(), String> {
        let tmp = self.tmp.take().expect("staged write has a temp file");
        // An earlier rename can have given another file the short name this target spells.
        let res = existing_long_name(&self.path, &self.target)
            .and_then(|_| fs::rename(&tmp, &self.target).map_err(|e| format!("{}: {}", self.path, io_msg(&e))));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        } else {
            self.created.clear();
        }
        res
    }
}

impl Drop for StagedWrite {
    fn drop(&mut self) {
        if let Some(tmp) = self.tmp.take() {
            let _ = fs::remove_file(tmp);
        }
        remove_empty_dirs(&self.created);
    }
}

/// Removes `dirs` (outermost first) from the innermost out, as long as they are empty.
fn remove_empty_dirs(dirs: &[PathBuf]) {
    for d in dirs.iter().rev() {
        if fs::remove_dir(d).is_err() {
            break;
        }
    }
}

/// Folds case one character at a time, with no context (no final-sigma rule), so file names
/// that NTFS treats as one name get one key.
pub fn fold_case(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

/// `s` with each control character written as `\u{..}`, so a name can never break a report
/// line.
fn escape_controls(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { format!("\\u{{{:x}}}", c as u32) } else { c.to_string() }).collect()
}

/// Characters Windows forbids in a file name (`:` has its own message); refused on every OS so
/// scripts behave the same everywhere.
const FORBIDDEN: [char; 6] = ['<', '>', '"', '|', '?', '*'];

/// The canonical path of `target` if it exists. On Windows, refuses a `target` whose name is a
/// short (8.3) alias of a file with another long name: writing it would replace that file.
fn existing_long_name(path: &str, target: &Path) -> Result<Option<PathBuf>, String> {
    if fs::symlink_metadata(target).is_err() {
        return Ok(None);
    }
    let c = dunce::canonicalize(target).map_err(|e| format!("{path}: {}", io_msg(&e)))?;
    if cfg!(windows) {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let long = name(&c);
        if fold_case(&name(target)) != fold_case(&long) {
            let norm = normalize_path(path);
            let dir = &norm[..norm.rfind('/').map_or(0, |i| i + 1)];
            return Err(format!("{path}: is a short (8.3) name of the existing file {dir}{long}; use another name"));
        }
    }
    Ok(Some(c))
}

/// Normalizes a script path: `\` becomes `/`. Used for display and for comparing paths.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// A short, fixed English description of an I/O error, so reports do not depend on the OS
/// or its language.
pub fn io_msg(e: &io::Error) -> String {
    use io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "not found".into(),
        K::PermissionDenied => "permission denied".into(),
        K::AlreadyExists => "already exists".into(),
        K::NotADirectory => "a parent is not a directory".into(),
        K::IsADirectory => "is a directory".into(),
        K::DirectoryNotEmpty => "directory not empty".into(),
        K::StorageFull => "disk full".into(),
        K::ReadOnlyFilesystem => "read-only file system".into(),
        K::InvalidFilename => "invalid file name".into(),
        K::UnexpectedEof => "unexpected end of file".into(),
        k => format!("I/O error ({k:?})"),
    }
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
            let c = dunce::canonicalize(r).map_err(|e| format!("root {}: {}", r.display(), io_msg(&e)))?;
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
        let c = dunce::canonicalize(&full).map_err(|e| format!("{path}: {}", io_msg(&e)))?;
        self.ensure_inside(path, &c)?;
        if !c.is_file() {
            return Err(format!("{path}: not a file"));
        }
        Ok(c)
    }

    /// Checks that `path` may be written, without changing the filesystem. Returns where the
    /// file would land: the canonical path (long name, real case) of an existing file.
    pub fn check_write(&self, path: &str) -> Result<PathBuf, String> {
        let (target, _) = self.write_target(path)?;
        Ok(existing_long_name(path, &target)?.unwrap_or(target))
    }

    /// Resolves a file for writing, creating missing parent directories inside the root.
    /// The file itself must not be a symlink or a directory.
    pub fn resolve_write(&self, path: &str) -> Result<PathBuf, String> {
        Ok(self.prepare_write(path)?.0)
    }

    /// [`Self::resolve_write`], also returning the directories it created, outermost first.
    fn prepare_write(&self, path: &str) -> Result<(PathBuf, Vec<PathBuf>), String> {
        let (target, missing) = self.write_target(path)?;
        existing_long_name(path, &target)?;
        let mut created = Vec::new();
        for d in missing {
            if let Err(e) = fs::create_dir(&d) {
                if e.kind() == io::ErrorKind::AlreadyExists && d.is_dir() {
                    continue;
                }
                remove_empty_dirs(&created);
                return Err(format!("{path}: {}", io_msg(&e)));
            }
            created.push(d);
        }
        Ok((target, created))
    }

    /// The target file and its missing parent directories (outermost first). Touches nothing.
    fn write_target(&self, path: &str) -> Result<(PathBuf, Vec<PathBuf>), String> {
        let full = self.join(path)?;
        let name = full.file_name().ok_or_else(|| format!("{path}: not a file name"))?.to_owned();
        let parent = full.parent().ok_or_else(|| format!("{path}: no parent directory"))?;
        // Find the nearest existing ancestor; everything below it is plain names (checked by join).
        let mut existing = parent.to_path_buf();
        let mut missing = Vec::new();
        while fs::symlink_metadata(&existing).is_err() {
            missing.push(existing.file_name().ok_or_else(|| format!("{path}: bad path"))?.to_owned());
            existing = existing.parent().ok_or_else(|| format!("{path}: bad path"))?.to_path_buf();
        }
        let mut dir = dunce::canonicalize(&existing).map_err(|e| format!("{path}: {}", io_msg(&e)))?;
        self.ensure_inside(path, &dir)?;
        if !dir.is_dir() {
            return Err(format!("{path}: a parent is a file, not a directory"));
        }
        let mut new_dirs = Vec::with_capacity(missing.len());
        for m in missing.iter().rev() {
            dir.push(m);
            new_dirs.push(dir.clone());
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
        Ok((target, new_dirs))
    }

    /// Reads a file of at most `max_bytes` bytes; `limit` names that limit in the error.
    pub fn read_file(&self, path: &str, max_bytes: u64, limit: &str) -> Result<Vec<u8>, String> {
        let p = self.resolve_read(path)?;
        let len = len_within(&p, path, max_bytes, limit)?;
        let mut buf = Vec::with_capacity(len as usize);
        File::open(&p)
            .and_then(|f| f.take(max_bytes + 1).read_to_end(&mut buf))
            .map_err(|e| format!("{path}: {}", io_msg(&e)))?;
        if buf.len() as u64 > max_bytes {
            return Err(format!("{path}: file grew past {max_bytes} bytes while reading (limit {limit})"));
        }
        Ok(buf)
    }

    /// The length of the file at `path` (sandboxed), refused above `max_bytes`; nothing is
    /// read, so a caller can reserve memory for the file first.
    pub fn file_len(&self, path: &str, max_bytes: u64, limit: &str) -> Result<u64, String> {
        len_within(&self.resolve_read(path)?, path, max_bytes, limit)
    }

    /// Writes `bytes` to a temp file next to `path` (creating parent directories inside the
    /// root). Nothing appears at `path` until [`StagedWrite::commit`].
    ///
    /// The temp file is `<name>.pigment-tmp`, or `<name>.<n>.pigment-tmp` if that exists: it
    /// is always a new file, so whatever already has that name (a user's file, a leftover of
    /// a crash) is never touched.
    pub fn stage_write(&self, path: &str, bytes: &[u8]) -> Result<StagedWrite, String> {
        const TRIES: u32 = 100;
        let (target, created) = self.prepare_write(path)?;
        let mut staged = StagedWrite { tmp: None, target, path: path.to_string(), created };
        let err = |e: &io::Error| format!("{path}: {}", io_msg(e));
        for n in 0..TRIES {
            let mut tmp_name = staged.target.file_name().unwrap_or_default().to_owned();
            if n > 0 {
                tmp_name.push(format!(".{n}"));
            }
            tmp_name.push(".pigment-tmp");
            let tmp = staged.target.with_file_name(tmp_name);
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(mut f) => {
                    staged.tmp = Some(tmp);
                    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| err(&e))?;
                    return Ok(staged);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(err(&e)),
            }
        }
        Err(format!("{path}: {TRIES} temp files named like it (*.pigment-tmp) are in the way; delete them"))
    }

    /// Writes `bytes` to `path` atomically: a temp file in the same directory, then rename.
    pub fn write_file_atomic(&self, path: &str, bytes: &[u8]) -> Result<(), String> {
        self.stage_write(path, bytes)?.commit()
    }

    /// Lists the files matching `pattern`, at most `max` of them, sorted by bytes.
    ///
    /// `*` (any run) and `?` (one character) work in the last path component only; `**`,
    /// `[...]` and `{a,b}` are not patterns. Case is ignored per character. A leading `.` must
    /// be matched literally, so `*` skips hidden files. The directory part goes through the
    /// sandbox like any path; directories in it, and names that are not UTF-8, never match.
    /// Results keep the pattern's spelling of the directory (`pages/` + name).
    pub fn glob(&self, pattern: &str, max: usize) -> Result<Vec<String>, String> {
        if pattern.is_empty() {
            return Err("empty pattern; give a file pattern, e.g. \"pages/*.png\"".into());
        }
        let pattern = normalize_path(pattern);
        let (dir, name) = pattern.split_at(pattern.rfind('/').map_or(0, |i| i + 1));
        if pattern.contains("**") {
            return Err(format!("{pattern}: '**' is not supported; * and ? match inside one directory"));
        }
        if dir.contains(['*', '?']) {
            return Err(format!("{pattern}: * and ? work only in the file name, not in a directory"));
        }
        if name.is_empty() {
            return Err(format!("{pattern}: ends in '/'; add a file pattern, e.g. \"{pattern}*.png\""));
        }
        let base = if dir.is_empty() {
            self.roots[0].clone()
        } else {
            // Rebuilt from its components, "pages/" is looked up as "pages", so a file there is
            // "not a directory" on every OS.
            let full: PathBuf = self.join(dir)?.components().collect();
            let c = dunce::canonicalize(&full).map_err(|e| format!("{dir}: {}", io_msg(&e)))?;
            self.ensure_inside(dir, &c)?;
            if !c.is_dir() {
                return Err(format!("{dir}: not a directory"));
            }
            c
        };
        let shown = if dir.is_empty() { "." } else { dir };
        let list_err = |e: io::Error| format!("{shown}: {}", io_msg(&e));
        let pat: Vec<char> = name.chars().collect();
        let mut out = Vec::new();
        for entry in fs::read_dir(&base).map_err(list_err)? {
            let entry = entry.map_err(list_err)?;
            let Ok(n) = entry.file_name().into_string() else { continue };
            // `is_dir` follows links, so a link to a directory is skipped as well.
            if !glob_match(&pat, &n.chars().collect::<Vec<_>>()) || entry.path().is_dir() {
                continue;
            }
            if out.len() == max {
                return Err(format!(
                    "{pattern}: matches more than {max} files (limit max_batch_files); narrow the pattern"
                ));
            }
            out.push(format!("{dir}{n}"));
        }
        out.sort();
        match out.iter().find_map(|p| unlistable(p)) {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }

    /// Validates a script path and joins it onto the base root. Touches no filesystem.
    fn join(&self, path: &str) -> Result<PathBuf, String> {
        if path.is_empty() {
            return Err("empty path".into());
        }
        let norm = normalize_path(path);
        let p = Path::new(&norm);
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
                    if n.ends_with('.') || n.ends_with(' ') {
                        return Err(format!("{path}: a name may not end in '.' or ' '"));
                    }
                    if is_reserved_name(&n) {
                        return Err(format!("{path}: '{n}' is a reserved device name"));
                    }
                    if let Some(c) = n.chars().find(|c| FORBIDDEN.contains(c)) {
                        return Err(format!("{path}: '{c}' is not allowed in a file name"));
                    }
                    if let Some(c) = n.chars().find(|c| c.is_control()) {
                        return Err(format!(
                            "{}: control character U+{:04X} is not allowed in a file name",
                            escape_controls(path),
                            c as u32
                        ));
                    }
                }
                Component::Prefix(pre) => {
                    if !matches!(pre.kind(), Prefix::Disk(_)) || !p.has_root() {
                        return Err(format!(
                            "{path}: only relative paths or plain absolute paths (C:/dir/file) are allowed"
                        ));
                    }
                }
                Component::RootDir | Component::CurDir => {}
            }
        }
        Ok(self.roots[0].join(p))
    }

    fn ensure_inside(&self, path: &str, canonical: &Path) -> Result<(), String> {
        if self.roots.iter().any(|r| canonical.starts_with(r)) {
            Ok(())
        } else {
            Err(format!("{path}: outside the allowed roots"))
        }
    }
}

/// Why glob refuses the match `p`: a `\` (a separator in every script path) or a control
/// character (it could forge lines of the report).
fn unlistable(p: &str) -> Option<String> {
    let what = if p.contains('\\') {
        "'\\'"
    } else if p.contains(char::is_control) {
        "a control character"
    } else {
        return None;
    };
    Some(format!("{}: a file name containing {what} is not supported; rename the file", escape_controls(p)))
}

/// `*` and `?` against a file name. A leading `.` in the name must be matched literally.
fn glob_match(p: &[char], n: &[char]) -> bool {
    if n.first() == Some(&'.') && p.first() != Some(&'.') {
        return false;
    }
    // Greedy with backtracking to the last `*`: linear in practice, O(p·n) at worst.
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None, 0);
    while ni < n.len() {
        if pi < p.len() && p[pi] == '*' {
            (star, mark) = (Some(pi), ni);
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || same_char(p[pi], n[ni])) {
            pi += 1;
            ni += 1;
        } else if let Some(s) = star {
            mark += 1;
            (pi, ni) = (s + 1, mark);
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Equal ignoring case, one character against one: `?` stays one character even where a
/// case mapping gives two (`İ` lower-cases to `i̇`).
fn same_char(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase()) || a.to_uppercase().eq(b.to_uppercase())
}

/// Windows device names, rejected on every OS so scripts behave the same everywhere.
fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: Vec<char> = chars.collect();
    (prefix == "COM" || prefix == "LPT") && matches!(rest.as_slice(), ['1'..='9' | '¹' | '²' | '³'])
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

/// The length of the resolved file `p` (named `path` in errors), refused above `max_bytes`.
fn len_within(p: &Path, path: &str, max_bytes: u64, limit: &str) -> Result<u64, String> {
    let len = fs::metadata(p).map_err(|e| format!("{path}: {}", io_msg(&e)))?.len();
    if len > max_bytes {
        return Err(format!("{path}: file is {len} bytes; max is {max_bytes} (limit {limit})"));
    }
    Ok(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m1b_review_glob_refuses_control_chars_unit() {
        assert_eq!(unlistable("pages/a.png"), None);
        assert_eq!(
            unlistable("pages/b\nwrote x.png").unwrap(),
            "pages/b\\u{a}wrote x.png: a file name containing a control character is not supported; rename the file"
        );
        assert_eq!(
            unlistable("p/\u{1b}[2J\u{85}.png").unwrap(),
            "p/\\u{1b}[2J\\u{85}.png: a file name containing a control character is not supported; rename the file"
        );
        assert_eq!(
            unlistable("p/b\\c.png").unwrap(),
            "p/b\\c.png: a file name containing '\\' is not supported; rename the file"
        );
    }

    #[test]
    fn reserved_names() {
        for n in ["CON", "con.png", "Nul", "COM1.txt", "lpt9", "aux ", "COM¹.png", "lpt²", "CONIN$", "conout$.png"] {
            assert!(is_reserved_name(n), "{n}");
        }
        for n in ["console.png", "COM0", "COM10", "nullable", "page.png", "COM", "LPT¹2"] {
            assert!(!is_reserved_name(n), "{n}");
        }
    }
}
