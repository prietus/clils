//! Network locations (sftp://, smb://, nfs://, ftp://, dav://…) through GVfs.
//!
//! `gio mount` makes a remote location appear as an ordinary folder under
//! `$XDG_RUNTIME_DIR/gvfs`, so the rest of the browser needs no special cases.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn is_uri(text: &str) -> bool {
    text.split_once("://")
        .is_some_and(|(scheme, _)| !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-'))
}

/// Folder under which GVfs exposes its mounts.
pub fn root() -> Option<PathBuf> {
    dirs::runtime_dir().map(|d| d.join("gvfs"))
}

pub fn is_remote(path: &Path) -> bool {
    root().is_some_and(|r| path.starts_with(&r) && path != r)
}

/// Turns a GVfs mount folder name such as `sftp:host=example.org,user=me` or
/// `smb-share:server=nas,share=media` into an address: `sftp://me@example.org`.
pub fn pretty_mount(name: &str) -> String {
    let Some((scheme, rest)) = name.split_once(':') else {
        return name.to_string();
    };
    let get = |key: &str| {
        rest.split(',')
            .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
    };
    let Some(host) = get("host").or_else(|| get("server")) else {
        return name.to_string();
    };
    let mut out = format!("{}://", scheme.trim_end_matches("-share"));
    if let Some(user) = get("user") {
        out.push_str(user);
        out.push('@');
    }
    out.push_str(host);
    if let Some(port) = get("port") {
        out.push(':');
        out.push_str(port);
    }
    if let Some(share) = get("share") {
        out.push('/');
        out.push_str(share.trim_start_matches("%2F"));
    }
    out
}

/// Runs `gio info` and returns the value of one of its `label: value` lines.
fn gio_info(target: &std::ffi::OsStr, label: &str) -> Option<String> {
    let out = Command::new("gio")
        .arg("info")
        .arg("--")
        .arg(target)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix(label).map(|v| v.trim().to_string()))
}

/// Local folder of an already mounted URI, if any.
pub fn local_path(uri: &str) -> Option<PathBuf> {
    gio_info(uri.as_ref(), "local path:")
        .map(PathBuf::from)
        .filter(|p| p.exists())
}

/// The URI behind a folder inside a GVfs mount (to bookmark it durably).
pub fn uri_of(path: &Path) -> Option<String> {
    gio_info(path.as_os_str(), "uri:").filter(|u| is_uri(u) && !u.starts_with("file://"))
}

/// Currently mounted network locations: (label, local folder).
pub fn mounts() -> Vec<(String, PathBuf)> {
    let Some(root) = root() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut list: Vec<(String, PathBuf)> = rd
        .flatten()
        .map(|e| {
            let path = e.path();
            let label = uri_of(&path).unwrap_or_else(|| e.file_name().to_string_lossy().into_owned());
            (label, path)
        })
        .collect();
    list.sort();
    list
}

/// Disconnects the mount that contains `path`.
pub fn unmount(path: &Path) -> Result<(), String> {
    let root = root().ok_or("GVfs is not available")?;
    let rel = path.strip_prefix(&root).map_err(|_| "not a network location")?;
    let top = rel.components().next().ok_or("not a network location")?;
    let out = Command::new("gio")
        .arg("mount")
        .arg("-u")
        .arg("--")
        .arg(root.join(top))
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Mounts `uri` with the terminal handed over to `gio`, so it can ask for a
/// user name, password or host-key confirmation. The caller must have left the
/// TUI. Returns whether the mount succeeded.
pub fn mount_interactive(uri: &str) -> bool {
    use std::os::unix::process::CommandExt;
    println!("Connecting to {uri}\nAnswer any questions below. Ctrl+C aborts.\n");
    // Ctrl+C must stop gio, not the browser.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let mut cmd = Command::new("gio");
    cmd.arg("mount").arg("--").arg(uri);
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let ok = cmd.status().map(|s| s.success()).unwrap_or(false);
    unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
    if !ok {
        println!("\nCould not connect. Press Enter to go back to the browser.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
    ok
}
