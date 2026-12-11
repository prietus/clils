//! File operations and permission checks.

use std::ffi::{CStr, CString};
use std::fs;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A per-user base folder. Linux follows the XDG rules through `dirs`; macOS
/// uses the same dot folders (`~/.config`, `~/.cache`, `~/.local/share`)
/// instead of `~/Library`, as terminal programs usually do there.
fn base_dir(xdg_var: &str, fallback: &str, native: fn() -> Option<PathBuf>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        std::env::var_os(xdg_var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| dirs::home_dir().map(|h| h.join(fallback)))
    } else {
        native()
    }
}

/// `~/.config/clils`
pub fn config_dir() -> Option<PathBuf> {
    base_dir("XDG_CONFIG_HOME", ".config", dirs::config_dir).map(|d| d.join("clils"))
}

/// `~/.cache/clils`
pub fn cache_dir() -> Option<PathBuf> {
    base_dir("XDG_CACHE_HOME", ".cache", dirs::cache_dir).map(|d| d.join("clils"))
}

/// `~/.local/share/clils`
#[cfg(target_os = "macos")]
pub fn data_dir() -> Option<PathBuf> {
    base_dir("XDG_DATA_HOME", ".local/share", dirs::data_dir).map(|d| d.join("clils"))
}

/// Copies what macOS keeps beside the contents of a file or folder: extended
/// attributes (Finder tags, quarantine, resource forks) and ACLs. Best effort.
#[cfg(target_os = "macos")]
fn copy_extras(src: &Path, dst: &Path) {
    let (Ok(s), Ok(d)) = (
        CString::new(src.as_os_str().as_bytes()),
        CString::new(dst.as_os_str().as_bytes()),
    ) else {
        return;
    };
    let flags = libc::COPYFILE_XATTR | libc::COPYFILE_ACL | libc::COPYFILE_NOFOLLOW;
    unsafe { libc::copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), flags) };
}

#[cfg(not(target_os = "macos"))]
fn copy_extras(_src: &Path, _dst: &Path) {}

/// `access(2)` using the effective uid/gid.
pub fn access(path: &Path, mode: libc::c_int) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::faccessat(libc::AT_FDCWD, c.as_ptr(), mode, libc::AT_EACCESS) == 0 }
}

pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

pub fn user_name(uid: u32) -> String {
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            uid.to_string()
        } else {
            CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
        }
    }
}

pub fn group_name(gid: u32) -> String {
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            gid.to_string()
        } else {
            CStr::from_ptr((*gr).gr_name).to_string_lossy().into_owned()
        }
    }
}

/// A string like `drwxr-xr-x`.
pub fn mode_string(mode: u32) -> String {
    // The S_IF* constants are u16 on macOS and u32 on Linux.
    const fn kind(bits: libc::mode_t) -> u32 {
        bits as u32
    }
    let t = match mode & kind(libc::S_IFMT) {
        x if x == kind(libc::S_IFDIR) => 'd',
        x if x == kind(libc::S_IFLNK) => 'l',
        x if x == kind(libc::S_IFIFO) => 'p',
        x if x == kind(libc::S_IFSOCK) => 's',
        x if x == kind(libc::S_IFBLK) => 'b',
        x if x == kind(libc::S_IFCHR) => 'c',
        _ => '-',
    };
    let mut s = String::with_capacity(10);
    s.push(t);
    let bit = |m: u32, c: char| if mode & m != 0 { c } else { '-' };
    let exec = |x: u32, special: u32, lo: char, up: char| match (mode & x != 0, mode & special != 0)
    {
        (true, true) => lo,
        (false, true) => up,
        (true, false) => 'x',
        (false, false) => '-',
    };
    s.push(bit(0o400, 'r'));
    s.push(bit(0o200, 'w'));
    s.push(exec(0o100, 0o4000, 's', 'S'));
    s.push(bit(0o040, 'r'));
    s.push(bit(0o020, 'w'));
    s.push(exec(0o010, 0o2000, 's', 'S'));
    s.push(bit(0o004, 'r'));
    s.push(bit(0o002, 'w'));
    s.push(exec(0o001, 0o1000, 't', 'T'));
    s
}

/// "owner root, mode drwxr-xr-x"
pub fn describe(path: &Path) -> String {
    match fs::symlink_metadata(path) {
        Ok(m) => format!(
            "owner {}, mode {}",
            user_name(m.uid()),
            mode_string(m.mode())
        ),
        Err(_) => "its permissions cannot be read".into(),
    }
}

fn shown(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Can this item be read (to copy or open it)?
pub fn check_readable(path: &Path) -> Result<(), String> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Err(format!("“{}” no longer exists", shown(path)));
    };
    if meta.file_type().is_symlink() {
        return Ok(()); // the link itself can always be copied
    }
    if meta.is_dir() {
        if !access(path, libc::R_OK) {
            return Err(format!(
                "“{}”: you don't have read permission to list this folder ({})",
                shown(path),
                describe(path)
            ));
        }
        if !access(path, libc::X_OK) {
            return Err(format!(
                "“{}”: you don't have permission to enter this folder ({})",
                shown(path),
                describe(path)
            ));
        }
    } else if !access(path, libc::R_OK) {
        return Err(format!(
            "“{}”: you don't have read permission ({})",
            shown(path),
            describe(path)
        ));
    }
    Ok(())
}

/// Can entries be created in or removed from `dir`?
pub fn check_dir_writable(dir: &Path) -> Result<(), String> {
    if !access(dir, libc::W_OK) {
        return Err(format!(
            "you don't have write permission on {} ({})",
            dir.display(),
            describe(dir)
        ));
    }
    if !access(dir, libc::X_OK) {
        return Err(format!(
            "you don't have search permission on {} ({})",
            dir.display(),
            describe(dir)
        ));
    }
    Ok(())
}

/// Can `path` be removed from its folder (delete, move, rename)?
pub fn check_removable(path: &Path) -> Result<(), String> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Err(format!("“{}” no longer exists", shown(path)));
    };
    let Some(parent) = path.parent() else {
        return Err(format!("“{}”: this is the filesystem root", path.display()));
    };
    check_dir_writable(parent).map_err(|e| format!("“{}”: {}", shown(path), e))?;
    // Sticky bit (e.g. /tmp): only the owner of the file or of the folder may remove it.
    if let Ok(pm) = fs::metadata(parent) {
        let me = euid();
        if pm.mode() & 0o1000 != 0 && me != 0 && me != meta.uid() && me != pm.uid() {
            return Err(format!(
                "“{}”: folder {} is sticky and the item belongs to {}",
                shown(path),
                parent.display(),
                user_name(meta.uid())
            ));
        }
    }
    Ok(())
}

/// Deleting a folder also requires being able to empty it.
pub fn check_deletable(path: &Path) -> Result<(), String> {
    check_removable(path)?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_dir() {
            let empty = fs::read_dir(path)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false);
            if !empty && !access(path, libc::R_OK | libc::W_OK | libc::X_OK) {
                return Err(format!(
                    "“{}”: you don't have permission to empty this folder ({})",
                    shown(path),
                    describe(path)
                ));
            }
        }
    }
    Ok(())
}

/// Turns an I/O error into a readable message.
pub fn explain(err: &io::Error, path: &Path) -> String {
    let what = match err.kind() {
        io::ErrorKind::PermissionDenied => format!("permission denied ({})", describe(path)),
        io::ErrorKind::NotFound => "does not exist".to_string(),
        io::ErrorKind::AlreadyExists => "already exists".to_string(),
        io::ErrorKind::DirectoryNotEmpty => "the folder is not empty".to_string(),
        io::ErrorKind::ReadOnlyFilesystem => "read-only filesystem".to_string(),
        io::ErrorKind::StorageFull => "no space left on the disk".to_string(),
        _ => err.to_string(),
    };
    format!("“{}”: {}", shown(path), what)
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// A free name inside `dir`: `photo.jpg`, `photo (copy).jpg`, `photo (copy 2).jpg`…
pub fn unique_dest(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if !exists(&first) {
        return first;
    }
    let p = Path::new(name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut n = 1u32;
    loop {
        let cand = if n == 1 {
            format!("{stem} (copy){ext}")
        } else {
            format!("{stem} (copy {n}){ext}")
        };
        let cand = dir.join(cand);
        if !exists(&cand) {
            return cand;
        }
        n += 1;
    }
}

/// Shared state of a long operation: progress counters plus a cancel flag.
#[derive(Default)]
pub struct Progress {
    /// Bytes to copy in total (0 = unknown) and bytes copied so far.
    pub bytes_total: AtomicU64,
    pub bytes_done: AtomicU64,
    pub items_total: AtomicUsize,
    pub items_done: AtomicUsize,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Error text used internally to unwind a canceled operation.
pub(crate) const CANCELED: &str = "\u{1}canceled";

/// Total size in bytes of a file or of everything under a folder.
fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_dir() {
        fs::read_dir(path)
            .map(|rd| rd.flatten().map(|de| tree_size(&de.path())).sum())
            .unwrap_or(0)
    } else if meta.is_file() {
        meta.len()
    } else {
        0
    }
}

/// Copies one regular file in chunks so progress can be reported and the copy
/// canceled halfway; a canceled or failed copy leaves no partial file behind.
fn copy_file(src: &Path, dst: &Path, meta: &fs::Metadata, prog: &Progress) -> Result<(), String> {
    let mut input = fs::File::open(src).map_err(|e| explain(&e, src))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| {
            // Not being able to create the file is about the destination folder.
            if e.kind() == io::ErrorKind::PermissionDenied {
                explain(&e, dst.parent().unwrap_or(dst))
            } else {
                explain(&e, dst)
            }
        })?;
    let mut buf = vec![0u8; 1 << 20];
    let result = loop {
        if prog.canceled() {
            break Err(CANCELED.to_string());
        }
        match input.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => {
                if let Err(e) = output.write_all(&buf[..n]) {
                    break Err(explain(&e, dst));
                }
                prog.bytes_done.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => break Err(explain(&e, src)),
        }
    };
    drop(output);
    match result {
        Ok(()) => {
            copy_extras(src, dst);
            let _ = fs::set_permissions(dst, meta.permissions());
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(dst);
            Err(e)
        }
    }
}

/// Recursive copy that preserves symlinks and permissions.
pub fn copy_recursive(src: &Path, dst: &Path, prog: &Progress) -> Result<(), String> {
    if prog.canceled() {
        return Err(CANCELED.to_string());
    }
    let meta = fs::symlink_metadata(src).map_err(|e| explain(&e, src))?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src).map_err(|e| explain(&e, src))?;
        std::os::unix::fs::symlink(target, dst).map_err(|e| explain(&e, dst))?;
    } else if ft.is_dir() {
        fs::create_dir(dst).map_err(|e| explain(&e, dst))?;
        let rd = fs::read_dir(src).map_err(|e| explain(&e, src))?;
        let mut first_err = None;
        for de in rd {
            let de = de.map_err(|e| explain(&e, src))?;
            if let Err(e) = copy_recursive(&de.path(), &dst.join(de.file_name()), prog) {
                let stop = e == CANCELED;
                first_err.get_or_insert(e);
                if stop {
                    break;
                }
            }
        }
        copy_extras(src, dst);
        // Permissions last: the source folder might be read-only.
        let _ = fs::set_permissions(dst, meta.permissions());
        if let Some(e) = first_err {
            return Err(e);
        }
    } else if ft.is_file() {
        copy_file(src, dst, &meta, prog)?;
    } else {
        return Err(format!("“{}”: special files are not copied", shown(src)));
    }
    Ok(())
}

pub fn remove(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| explain(&e, path))?;
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(|e| explain(&e, path))
    } else {
        fs::remove_file(path).map_err(|e| explain(&e, path))
    }
}

pub fn move_to(src: &Path, dst: &Path, prog: &Progress) -> Result<(), String> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        // Different filesystem: copy, then delete the source.
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            prog.bytes_total.fetch_add(tree_size(src), Ordering::Relaxed);
            copy_recursive(src, dst, prog)?;
            remove(src)
        }
        Err(e) => Err(explain(&e, src)),
    }
}

pub struct PasteOutcome {
    pub done: usize,
    pub errors: Vec<String>,
    pub canceled: bool,
}

/// Pastes `sources` into `dest_dir`, reporting progress and honoring cancel.
pub fn paste(sources: &[PathBuf], dest_dir: &Path, cut: bool, prog: &Progress) -> PasteOutcome {
    let mut out = PasteOutcome { done: 0, errors: Vec::new(), canceled: false };
    prog.items_total.store(sources.len(), Ordering::Relaxed);
    if !cut {
        // A move inside one filesystem is instant, so only copies are sized up front.
        prog.bytes_total
            .store(sources.iter().map(|s| tree_size(s)).sum(), Ordering::Relaxed);
    }
    for src in sources {
        if prog.canceled() {
            out.canceled = true;
            break;
        }
        let Some(name) = src.file_name() else {
            out.errors
                .push(format!("“{}”: the filesystem root cannot be pasted", src.display()));
            continue;
        };
        if !exists(src) {
            out.errors.push(format!("“{}” no longer exists", shown(src)));
            continue;
        }
        let is_real_dir = fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false);
        if is_real_dir && dest_dir.starts_with(src) {
            out.errors.push(format!(
                "“{}”: cannot {} a folder into itself",
                shown(src),
                if cut { "move" } else { "copy" }
            ));
            continue;
        }
        if cut && src.parent() == Some(dest_dir) {
            out.done += 1; // already here
            prog.items_done.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let dst = unique_dest(dest_dir, name);
        let res = if cut {
            move_to(src, &dst, prog)
        } else {
            copy_recursive(src, &dst, prog)
        };
        match res {
            Ok(()) => out.done += 1,
            Err(e) if e == CANCELED => {
                // Don't leave a half-copied item behind; the source is intact.
                let _ = remove(&dst);
                out.canceled = true;
                break;
            }
            Err(e) => out.errors.push(e),
        }
        prog.items_done.fetch_add(1, Ordering::Relaxed);
    }
    out
}

pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Local time as `YYYY-MM-DD HH:MM`.
pub fn format_time(mtime_ns: i128) -> String {
    let secs = (mtime_ns / 1_000_000_000) as libc::time_t;
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&secs, &mut tm).is_null() {
            return String::new();
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn copies_keep_extended_attributes() {
        let base = std::env::temp_dir().join(format!("clils-xattr-{}", std::process::id()));
        let src = base.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("file"), b"data").unwrap();
        let tag = |path: &Path| {
            let ok = Command::new("xattr")
                .args(["-w", "org.clils.test", "kept"])
                .arg(path)
                .status()
                .unwrap()
                .success();
            assert!(ok);
        };
        tag(&src);
        tag(&src.join("file"));

        let prog = Progress::default();
        let dst = base.join("dst");
        copy_recursive(&src, &dst, &prog).unwrap();

        for path in [dst.clone(), dst.join("file")] {
            let out = Command::new("xattr").args(["-p", "org.clils.test"]).arg(&path).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "kept", "{}", path.display());
        }
        assert_eq!(fs::read(dst.join("file")).unwrap(), b"data");
        fs::remove_dir_all(&base).unwrap();
    }
}
