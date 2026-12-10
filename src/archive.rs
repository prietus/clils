//! Creating and extracting archives with bsdtar (libarchive).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::fsops::{self, Progress, CANCELED};

/// Suffixes recognized as archives, longest first so `.tar.gz` wins over `.gz`.
const SUFFIXES: [&str; 16] = [
    ".tar.zst", ".tar.bz2", ".tar.gz", ".tar.xz", ".tar.lz4", ".tzst", ".tbz2", ".tgz", ".txz",
    ".tar", ".zip", ".7z", ".rar", ".jar", ".iso", ".cpio",
];

/// Formats offered when creating an archive (what bsdtar can write).
pub const WRITABLE: [&str; 6] = [".zip", ".tar.gz", ".tar.xz", ".tar.zst", ".tar", ".7z"];

fn split_suffix(name: &str) -> Option<(&str, &str)> {
    let lower = name.to_lowercase();
    SUFFIXES
        .iter()
        .find(|s| lower.ends_with(*s) && lower.len() > s.len())
        .map(|s| name.split_at(name.len() - s.len()))
}

pub fn is_archive(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| split_suffix(n).is_some())
}

pub fn is_writable_format(name: &str) -> bool {
    let lower = name.to_lowercase();
    WRITABLE.iter().any(|s| lower.ends_with(s) && lower.len() > s.len())
}

/// Runs a tool to completion, killing it if the operation is canceled.
fn run(mut cmd: Command, prog: &Progress) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "bsdtar is not installed (it is part of libarchive)".to_string()
            } else {
                format!("bsdtar: {e}")
            }
        })?;
    // Drain stderr on the side so a chatty tool can't block on a full pipe.
    let mut stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut text);
        }
        text
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if prog.canceled() => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CANCELED.to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(format!("bsdtar: {e}")),
        }
    };
    if status.success() {
        return Ok(());
    }
    let text = reader.join().unwrap_or_default();
    // The first line that isn't noise says what went wrong.
    let reason = text
        .lines()
        .map(|l| l.trim().trim_start_matches("bsdtar: "))
        .find(|l| !l.is_empty() && !l.starts_with("Error exit"))
        .unwrap_or("the archive tool failed")
        .to_string();
    Err(reason)
}

/// Packs `sources` (all inside `base`) into the new archive `dest`; the format
/// follows the file name. Nothing is left behind on failure or cancel.
pub fn compress(sources: &[PathBuf], base: &Path, dest: &Path, prog: &Progress) -> Result<(), String> {
    let mut cmd = Command::new("bsdtar");
    cmd.arg("-a").arg("-cf").arg(dest).arg("-C").arg(base).arg("--");
    for s in sources {
        cmd.arg(s.strip_prefix(base).unwrap_or(s));
    }
    run(cmd, prog).inspect_err(|_| {
        let _ = fs::remove_file(dest);
    })
}

/// Extracts `archive` into a new folder inside `dest_dir` named after it, so
/// nothing existing is overwritten. Returns the folder (or file) created.
pub fn extract(archive: &Path, dest_dir: &Path, prog: &Progress) -> Result<PathBuf, String> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = split_suffix(&name).map_or(name.as_str(), |(stem, _)| stem);
    let target = fsops::unique_dest(dest_dir, std::ffi::OsStr::new(stem));
    fs::create_dir(&target).map_err(|e| fsops::explain(&e, &target))?;

    let mut cmd = Command::new("bsdtar");
    cmd.arg("-xf").arg(archive).arg("-C").arg(&target);
    if let Err(e) = run(cmd, prog) {
        let _ = fs::remove_dir_all(&target);
        return Err(e);
    }
    Ok(flatten(&target, dest_dir).unwrap_or(target))
}

/// An archive that already holds a single top-level folder would end up as
/// `name/name/…`; lift that folder up one level instead.
fn flatten(target: &Path, dest_dir: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(target).ok()?;
    let only = entries.next()?.ok()?;
    if entries.next().is_some() || !only.file_type().ok()?.is_dir() {
        return None;
    }
    // Step aside first: the inner folder often has the same name as `target`.
    let parked = fsops::unique_dest(dest_dir, std::ffi::OsStr::new(".clils-extract"));
    fs::rename(only.path(), &parked).ok()?;
    let _ = fs::remove_dir(target);
    let final_path = fsops::unique_dest(dest_dir, &only.file_name());
    match fs::rename(&parked, &final_path) {
        Ok(()) => Some(final_path),
        Err(_) => Some(parked),
    }
}
