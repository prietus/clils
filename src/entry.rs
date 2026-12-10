//! Directory listing and (MIME) type detection.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use crate::fsops;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    Image,
    Video,
    Audio,
    Text,
    Archive,
    Pdf,
    Other,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub link_target: Option<PathBuf>,
    pub size: u64,
    /// mtime in nanoseconds since the epoch (0 if unknown).
    pub mtime: i128,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mime: String,
    /// Can it be read (and, for a folder, entered)?
    pub readable: bool,
}

impl Entry {
    pub fn kind(&self) -> Kind {
        if self.is_dir {
            return Kind::Dir;
        }
        let m = self.mime.as_str();
        if m.starts_with("image/") {
            Kind::Image
        } else if m.starts_with("video/") {
            Kind::Video
        } else if m.starts_with("audio/") {
            Kind::Audio
        } else if m == "application/pdf" {
            Kind::Pdf
        } else if m.starts_with("text/")
            || m.ends_with("json")
            || m.ends_with("xml")
            || m.ends_with("javascript")
            || m.ends_with("x-sh")
            || m.ends_with("toml")
            || m.ends_with("yaml")
        {
            Kind::Text
        } else if [
            "zip", "x-tar", "gzip", "x-bzip2", "x-xz", "x-7z-compressed", "zstd", "x-rar",
            "vnd.rar", "x-compress",
        ]
        .iter()
        .any(|s| m.ends_with(s))
        {
            Kind::Archive
        } else {
            Kind::Other
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    Date,
    Size,
}

impl Sort {
    pub fn next(self) -> Self {
        match self {
            Sort::Name => Sort::Date,
            Sort::Date => Sort::Size,
            Sort::Size => Sort::Name,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Sort::Name => "name",
            Sort::Date => "date",
            Sort::Size => "size",
        }
    }
}

/// Looks at the first bytes to guess the type of a file with no known extension.
fn sniff(path: &Path) -> String {
    let mut buf = [0u8; 4096];
    let n = match fs::File::open(path).and_then(|mut f| f.read(&mut buf)) {
        Ok(n) => n,
        Err(_) => return "application/octet-stream".into(),
    };
    if n == 0 {
        return "inode/x-empty".into();
    }
    let head = &buf[..n];
    if let Some(t) = infer::get(head) {
        return t.mime_type().to_string();
    }
    if head.contains(&0) {
        return "application/octet-stream".into();
    }
    // A cut in the middle of a UTF-8 character must not disqualify text.
    let is_text = match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => n - e.valid_up_to() < 4 && n == buf.len(),
    };
    if is_text {
        if head.starts_with(b"#!") {
            "text/x-shellscript".into()
        } else {
            "text/plain".into()
        }
    } else {
        "application/octet-stream".into()
    }
}

fn mime_for(path: &Path, ft: &fs::FileType, readable: bool) -> String {
    if ft.is_dir() {
        return "inode/directory".into();
    }
    if ft.is_symlink() {
        return "inode/symlink".into(); // broken link
    }
    if ft.is_fifo() {
        return "inode/fifo".into();
    }
    if ft.is_socket() {
        return "inode/socket".into();
    }
    if ft.is_block_device() {
        return "inode/blockdevice".into();
    }
    if ft.is_char_device() {
        return "inode/chardevice".into();
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    // ".ts" is almost always TypeScript, not MPEG-TS video: decide by content.
    if ext.as_deref() == Some("ts") && readable {
        let s = sniff(path);
        return if s.starts_with("text/") {
            "text/x-typescript".into()
        } else {
            "video/mp2t".into()
        };
    }
    if let Some(m) = mime_guess::from_path(path).first() {
        return m.essence_str().to_string();
    }
    if readable {
        sniff(path)
    } else {
        "application/octet-stream".into()
    }
}

pub fn list_dir(dir: &Path, show_hidden: bool, sort: Sort) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for de in fs::read_dir(dir)? {
        let Ok(de) = de else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = de.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_symlink = lmeta.file_type().is_symlink();
        // For a broken link, fall back to the metadata of the link itself.
        let meta = if is_symlink {
            fs::metadata(&path).unwrap_or_else(|_| lmeta.clone())
        } else {
            lmeta
        };
        let ft = meta.file_type();
        let is_dir = ft.is_dir();
        let special = !is_dir && !ft.is_file();
        let readable = if is_dir {
            fsops::access(&path, libc::R_OK | libc::X_OK)
        } else {
            fsops::access(&path, libc::R_OK)
        };
        let mime = mime_for(&path, &ft, readable && !special);
        out.push(Entry {
            link_target: if is_symlink {
                fs::read_link(&path).ok()
            } else {
                None
            },
            name,
            is_dir,
            is_symlink,
            size: meta.len(),
            mtime: meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128,
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            mime,
            readable,
            path,
        });
    }
    out.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let by_name = || {
                a.name
                    .to_lowercase()
                    .cmp(&b.name.to_lowercase())
                    .then_with(|| a.name.cmp(&b.name))
            };
            match sort {
                Sort::Name => by_name(),
                Sort::Date => b.mtime.cmp(&a.mtime).then_with(by_name),
                Sort::Size => b.size.cmp(&a.size).then_with(by_name),
            }
        })
    });
    Ok(out)
}
