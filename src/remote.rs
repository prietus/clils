//! Network locations (sftp://, smb://, nfs://, ftp://, dav://…).
//!
//! A remote location is mounted as an ordinary folder under [`root`], so the
//! rest of the browser needs no special cases. On Linux GVfs does the work
//! (`gio mount`, under `$XDG_RUNTIME_DIR/gvfs`); on macOS the system's own
//! `mount_*` tools and `sshfs` do, under `~/.local/share/clils/mounts`. Both
//! name the mount folder the same way, e.g. `sftp:host=example.org,user=me`.

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(not(target_os = "macos"))]
use gvfs as backend;
#[cfg(target_os = "macos")]
use macos as backend;

pub use backend::{NOT_BROWSABLE_HINT, local_path, mounts, root, unmount, uri_of};

pub fn is_uri(text: &str) -> bool {
    text.split_once("://")
        .is_some_and(|(scheme, _)| !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-'))
}

pub fn is_remote(path: &Path) -> bool {
    root().is_some_and(|r| path.starts_with(&r) && path != r)
}

/// Turns a mount folder name such as `sftp:host=example.org,user=me` or
/// `smb-share:server=nas,share=media` into an address: `sftp://me@example.org`.
pub fn pretty_mount(name: &str) -> String {
    mount_address(name, false)
}

/// The address behind a mount folder name; with `encode` it is a valid URI
/// (special characters percent-encoded), otherwise it is meant to be read.
fn mount_address(name: &str, encode: bool) -> String {
    let Some((scheme, rest)) = name.split_once(':') else {
        return name.to_string();
    };
    let get = |key: &str| {
        rest.split(',')
            .find_map(|kv| kv.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
            .map(pct_decode)
    };
    let show = |value: String| if encode { pct_encode(&value) } else { value };
    let Some(host) = get("host").or_else(|| get("server")) else {
        return name.to_string();
    };
    let mut out = format!("{}://", scheme.trim_end_matches("-share"));
    if let Some(user) = get("user") {
        out.push_str(&show(user));
        out.push('@');
    }
    out.push_str(&host);
    if let Some(port) = get("port") {
        out.push(':');
        out.push_str(&port);
    }
    if let Some(share) = get("share") {
        out.push('/');
        out.push_str(&show(share.trim_start_matches('/').to_string()));
    }
    out
}

/// Decodes `%XX` sequences; anything that is not one is kept as it is.
fn pct_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(hi << 4 | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encodes everything but unreserved characters and `/`.
fn pct_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Runs a mount command that may ask questions on the terminal.
#[cfg(not(target_os = "macos"))]
fn run_interactive(cmd: &mut Command) -> std::io::Result<std::process::ExitStatus> {
    use std::os::unix::process::CommandExt;
    // Ctrl+C must stop the command, not the browser.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let status = cmd.status();
    unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
    status
}

/// Mounts `uri` with the terminal handed over to the mount tool, so it can ask
/// for a user name, password or host-key confirmation. The caller must have
/// left the TUI. Returns whether the mount succeeded.
pub fn mount_interactive(uri: &str) -> bool {
    println!("Connecting to {uri}\nAnswer any questions below. Ctrl+C aborts.\n");
    let result = backend::mount(uri);
    if let Err(msg) = &result {
        if !msg.is_empty() {
            println!("\n{msg}");
        }
        println!("\nCould not connect. Press Enter to go back to the browser.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
    result.is_ok()
}

/// Linux: GVfs.
#[cfg(not(target_os = "macos"))]
mod gvfs {
    use super::*;
    use std::process::Stdio;

    pub const NOT_BROWSABLE_HINT: &str = "Check that gvfs-fuse is running.";

    /// Folder under which GVfs exposes its mounts.
    pub fn root() -> Option<PathBuf> {
        dirs::runtime_dir().map(|d| d.join("gvfs"))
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

    /// Mounts `uri`; an empty error means `gio` has already explained it.
    pub fn mount(uri: &str) -> Result<(), String> {
        let mut cmd = Command::new("gio");
        cmd.arg("mount").arg("--").arg(uri);
        match run_interactive(&mut cmd) {
            Ok(status) if status.success() => Ok(()),
            Ok(_) => Err(String::new()),
            Err(e) => Err(format!("gio: {e}")),
        }
    }
}

/// macOS: `mount_smbfs`, `mount_nfs`, `mount_webdav`, `mount_ftp` and `sshfs`.
#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::process::Stdio;

    pub const NOT_BROWSABLE_HINT: &str = "Its folder inside the volume could not be found.";

    /// Folder that holds one mount point per connection.
    pub fn root() -> Option<PathBuf> {
        let dir = crate::fsops::data_dir()?.join("mounts");
        Some(std::fs::canonicalize(&dir).unwrap_or(dir))
    }

    /// The parts of `scheme://[user@]host[:port][/path]`, percent-decoded.
    #[derive(Debug, PartialEq)]
    struct Address {
        scheme: String,
        user: Option<String>,
        host: String,
        port: Option<String>,
        /// Empty, or starting with `/`.
        path: String,
    }

    fn parse(uri: &str) -> Option<Address> {
        let (scheme, rest) = uri.split_once("://")?;
        let rest = rest.split(['?', '#']).next().unwrap_or(rest);
        let (authority, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, ""),
        };
        let (user, hostport) = match authority.rsplit_once('@') {
            Some((u, h)) => (Some(pct_decode(u)).filter(|u| !u.is_empty()), h),
            None => (None, authority),
        };
        // An IPv6 host is written in brackets and has colons of its own.
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
            _ => (hostport, None),
        };
        if host.is_empty() {
            return None;
        }
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "ssh" => "sftp".to_string(),
            s => s.to_string(),
        };
        Some(Address {
            scheme,
            user,
            host: host.to_string(),
            port: port.map(str::to_string),
            path: pct_decode(path.trim_end_matches('/')),
        })
    }

    /// A connection: the folder it is mounted on and how to mount it.
    struct Target {
        /// Mount folder name, in the GVfs style.
        name: String,
        /// The address path below the mount point.
        sub: PathBuf,
        program: &'static str,
        /// Arguments that go before the mount point.
        args: Vec<String>,
    }

    /// Makes `value` safe as part of a mount folder name.
    fn escape(value: &str) -> String {
        let mut out = String::new();
        for c in value.chars() {
            match c {
                '%' | ',' | '/' | '=' => out.push_str(&format!("%{:02X}", c as u32)),
                c if c.is_control() => out.push_str(&format!("%{:02X}", c as u32)),
                c => out.push(c),
            }
        }
        out
    }

    fn folder_name(kind: &str, host_key: &str, a: &Address, share: Option<&str>) -> String {
        let mut name = format!("{kind}:{host_key}={}", escape(&a.host));
        if let Some(port) = &a.port {
            name.push_str(&format!(",port={port}"));
        }
        if let Some(share) = share {
            name.push_str(&format!(",share={}", escape(share)));
        }
        if let Some(user) = &a.user {
            name.push_str(&format!(",user={}", escape(user)));
        }
        name
    }

    /// `[user@]host[:port]` for a URL handed to a mount tool.
    fn authority(a: &Address) -> String {
        let mut out = String::new();
        if let Some(user) = &a.user {
            out.push_str(&pct_encode(user).replace('/', "%2F"));
            out.push('@');
        }
        out.push_str(&a.host);
        if let Some(port) = &a.port {
            out.push(':');
            out.push_str(port);
        }
        out
    }

    /// Works out where `uri` is (or would be) mounted. `mounted` tells
    /// whether a mount folder name is connected right now.
    fn resolve(uri: &str, mounted: &dyn Fn(&str) -> bool) -> Result<Target, String> {
        let a = parse(uri).ok_or_else(|| format!("“{uri}” is not a valid address"))?;
        let relative = |p: &str| PathBuf::from(p.trim_start_matches('/'));
        match a.scheme.as_str() {
            // The whole server is one mount, as with GVfs.
            "sftp" => {
                let mut args = vec!["-o".to_string(), "reconnect".to_string()];
                if let Some(port) = &a.port {
                    args.extend(["-p".to_string(), port.clone()]);
                }
                let login = a.user.as_ref().map(|u| format!("{u}@")).unwrap_or_default();
                args.push(format!("{login}{}:/", a.host));
                Ok(Target {
                    name: folder_name("sftp", "host", &a, None),
                    sub: relative(&a.path),
                    program: "sshfs",
                    args,
                })
            }
            // One mount per share: the first part of the path.
            "smb" => {
                let path = a.path.trim_start_matches('/');
                let (share, sub) = path.split_once('/').unwrap_or((path, ""));
                if share.is_empty() {
                    return Err(format!(
                        "Add the name of a shared folder to the address: smb://{}/share",
                        a.host
                    ));
                }
                let url = format!("//{}/{}", authority(&a), pct_encode(share));
                Ok(Target {
                    name: folder_name("smb-share", "server", &a, Some(share)),
                    sub: PathBuf::from(sub),
                    program: "mount_smbfs",
                    args: vec![url],
                })
            }
            // The address does not say where the exported folder ends, so an
            // existing mount of a parent folder is reused and otherwise the
            // whole path is mounted.
            "nfs" | "dav" | "davs" | "ftp" => {
                let kind = a.scheme.as_str();
                if kind == "nfs" && a.path.is_empty() {
                    return Err(format!(
                        "Add the exported folder to the address: nfs://{}/folder",
                        a.host
                    ));
                }
                let name_for = |share: &str| folder_name(kind, "host", &a, Some(share).filter(|s| !s.is_empty()));
                let mut prefix = a.path.as_str();
                let existing = loop {
                    if mounted(&name_for(prefix)) {
                        break Some(prefix);
                    }
                    match prefix.rfind('/') {
                        Some(i) => prefix = &prefix[..i],
                        None => break None,
                    }
                };
                let share = existing.unwrap_or(&a.path);
                let (program, args) = match kind {
                    "nfs" => ("mount_nfs", vec![format!("{}:{share}", a.host)]),
                    "ftp" => (
                        "mount_ftp",
                        vec!["-i".to_string(), format!("ftp://{}{}", authority(&a), pct_encode(share))],
                    ),
                    _ => {
                        let web = if kind == "davs" { "https" } else { "http" };
                        // The user name is asked for together with the password.
                        let host = authority(&Address { user: None, ..parse(uri).unwrap() });
                        ("mount_webdav", vec!["-i".to_string(), format!("{web}://{host}{}", pct_encode(share))])
                    }
                };
                Ok(Target {
                    name: name_for(share),
                    sub: relative(&a.path[share.len()..]),
                    program,
                    args,
                })
            }
            other => Err(format!(
                "{other}:// is not supported on macOS (use sftp, smb, nfs, dav, davs or ftp)"
            )),
        }
    }

    /// Whether something is mounted on `dir`.
    fn is_mount_point(dir: &Path) -> bool {
        let (Ok(here), Some(Ok(above))) = (dir.metadata(), dir.parent().map(Path::metadata)) else {
            return false;
        };
        here.dev() != above.dev()
    }

    fn is_mounted(root: &Path) -> impl Fn(&str) -> bool + '_ {
        move |name| is_mount_point(&root.join(name))
    }

    /// Local folder of an already mounted URI, if any.
    pub fn local_path(uri: &str) -> Option<PathBuf> {
        let root = root()?;
        let target = resolve(uri, &is_mounted(&root)).ok()?;
        let dir = root.join(&target.name);
        Some(dir.join(&target.sub)).filter(|p| is_mount_point(&dir) && p.exists())
    }

    /// The URI behind a folder inside a mount (to bookmark it durably).
    pub fn uri_of(path: &Path) -> Option<String> {
        let root = root()?;
        let rel = path.strip_prefix(&root).ok()?;
        let mut parts = rel.components();
        let name = parts.next()?.as_os_str().to_str()?;
        let mut uri = mount_address(name, true);
        if !is_uri(&uri) {
            return None;
        }
        let rest = parts.as_path().to_str()?;
        if !rest.is_empty() {
            if !uri.ends_with('/') {
                uri.push('/');
            }
            uri.push_str(&pct_encode(rest));
        }
        Some(uri)
    }

    /// Currently mounted network locations: (label, local folder).
    pub fn mounts() -> Vec<(String, PathBuf)> {
        let Some(root) = root() else { return Vec::new() };
        let Ok(rd) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut list: Vec<(String, PathBuf)> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| is_mount_point(p))
            .filter_map(|p| Some((uri_of(&p)?, p)))
            .collect();
        list.sort();
        list
    }

    /// Disconnects the mount that contains `path`.
    pub fn unmount(path: &Path) -> Result<(), String> {
        let root = root().ok_or("no folder for network locations")?;
        let rel = path.strip_prefix(&root).map_err(|_| "not a network location")?;
        let top = root.join(rel.components().next().ok_or("not a network location")?);
        let run = |program: &str, args: &[&str]| {
            Command::new(program)
                .args(args)
                .arg(&top)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("{program}: {e}"))
        };
        let out = run("umount", &[])?;
        if !out.status.success() && !run("diskutil", &["unmount"])?.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        // Only succeeds on the now empty mount point.
        let _ = std::fs::remove_dir(&top);
        Ok(())
    }

    /// Mounts `uri`; an empty error means the mount tool has already
    /// explained it.
    pub fn mount(uri: &str) -> Result<(), String> {
        let root = root().ok_or("no folder for network locations")?;
        let target = resolve(uri, &is_mounted(&root))?;
        let dir = root.join(&target.name);
        if is_mount_point(&dir) {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let status = run_until_mounted(Command::new(target.program).args(&target.args).arg(&dir), &dir);
        if is_mount_point(&dir) {
            return Ok(());
        }
        let _ = std::fs::remove_dir(&dir);
        match status {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && target.program == "sshfs" => Err(
                "sshfs is not installed. sftp:// needs it, together with macFUSE\n\
                 (https://macfuse.github.io) or FUSE-T (https://www.fuse-t.org)."
                    .to_string(),
            ),
            Err(e) => Err(format!("{}: {e}", target.program)),
            Ok(()) => Err(String::new()),
        }
    }

    /// Runs a mount command that may ask questions on the terminal, until it
    /// ends or `dir` becomes a mount point, whichever comes first.
    ///
    /// The system's `mount_*` tools end once the volume is mounted, but sshfs
    /// may stay in the foreground to serve it (macFUSE 5 cannot fork after
    /// mounting). So the command gets a process group of its own, which owns
    /// the terminal while the questions are asked and is left running in the
    /// background afterwards, out of reach of Ctrl+C and of the interface: its
    /// output goes to a file that is only shown while connecting.
    fn run_until_mounted(cmd: &mut Command, dir: &Path) -> std::io::Result<()> {
        use std::io::{Read, Seek, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;

        let log_path = std::env::temp_dir().join(format!("clils-mount-{}.log", std::process::id()));
        let mut log = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&log_path)?;
        let _ = std::fs::remove_file(&log_path);
        log.set_len(0)?;
        cmd.stdout(log.try_clone()?).stderr(log.try_clone()?);

        let tty = std::fs::File::open("/dev/tty").ok();
        let tty_fd = tty.as_ref().map(|t| t.as_raw_fd());
        let give_terminal = |fd: libc::c_int, group: libc::pid_t| unsafe {
            // A background process is stopped for taking the terminal unless
            // it ignores SIGTTOU.
            let before = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
            libc::tcsetpgrp(fd, group);
            libc::signal(libc::SIGTTOU, before);
        };
        unsafe {
            cmd.pre_exec(move || {
                libc::setpgid(0, 0);
                if let Some(fd) = tty_fd {
                    give_terminal(fd, libc::getpgrp());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;

        let mut shown = 0u64;
        let mut relay = |log: &mut std::fs::File| {
            let mut text = Vec::new();
            if log.seek(std::io::SeekFrom::Start(shown)).is_ok() && log.read_to_end(&mut text).is_ok() {
                shown += text.len() as u64;
                let mut out = std::io::stdout();
                let _ = out.write_all(&text);
                let _ = out.flush();
            }
        };
        let result = loop {
            relay(&mut log);
            match child.try_wait() {
                Ok(Some(_)) => break Ok(()),
                Ok(None) if is_mount_point(dir) => break Ok(()),
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Err(e) => break Err(e),
            }
        };
        relay(&mut log);
        if let Some(fd) = tty_fd {
            give_terminal(fd, unsafe { libc::getpgrp() });
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn target(uri: &str) -> (String, String, Vec<String>) {
            let t = resolve(uri, &|_| false).unwrap();
            (t.name, t.sub.display().to_string(), t.args)
        }

        #[test]
        fn addresses_map_to_mount_folders_and_commands() {
            assert_eq!(
                target("sftp://me@example.org:2222/srv/my%20files"),
                (
                    "sftp:host=example.org,port=2222,user=me".into(),
                    "srv/my files".into(),
                    vec!["-o".into(), "reconnect".into(), "-p".into(), "2222".into(), "me@example.org:/".into()],
                )
            );
            assert_eq!(target("ssh://example.org").0, "sftp:host=example.org");
            assert_eq!(
                target("smb://me@nas/My%20Media/films/new"),
                (
                    "smb-share:server=nas,share=My Media,user=me".into(),
                    "films/new".into(),
                    vec!["//me@nas/My%20Media".into()],
                )
            );
            assert_eq!(
                target("nfs://nas/export/data"),
                ("nfs:host=nas,share=%2Fexport%2Fdata".into(), "".into(), vec!["nas:/export/data".into()])
            );
            assert_eq!(
                target("davs://me@cloud.example.org/remote.php/dav"),
                (
                    "davs:host=cloud.example.org,share=%2Fremote.php%2Fdav,user=me".into(),
                    "".into(),
                    vec!["-i".into(), "https://cloud.example.org/remote.php/dav".into()],
                )
            );
            assert_eq!(target("ftp://ftp.example.org").0, "ftp:host=ftp.example.org");
            assert!(resolve("smb://nas", &|_| false).is_err());
            assert!(resolve("nfs://nas", &|_| false).is_err());
            assert!(resolve("gopher://example.org", &|_| false).is_err());
        }

        #[test]
        fn a_mounted_parent_folder_is_reused() {
            let mounted = |name: &str| name == "nfs:host=nas,share=%2Fexport";
            let t = resolve("nfs://nas/export/data/x", &mounted).unwrap();
            assert_eq!((t.name.as_str(), t.sub.to_str()), ("nfs:host=nas,share=%2Fexport", Some("data/x")));
        }

        #[test]
        fn mount_folders_map_back_to_addresses() {
            for uri in [
                "sftp://me@example.org:2222/srv/my%20files",
                "smb://me@nas/My%20Media/films",
                "nfs://nas/export/data",
                "davs://me@cloud.example.org/remote.php/dav",
            ] {
                let t = resolve(uri, &|_| false).unwrap();
                let path = root().unwrap().join(&t.name).join(&t.sub);
                assert_eq!(uri_of(&path).as_deref(), Some(uri));
            }
            assert_eq!(pretty_mount("smb-share:server=nas,share=My Media,user=me"), "smb://me@nas/My Media");
            assert_eq!(pretty_mount("nfs:host=nas,share=%2Fexport%2Fdata"), "nfs://nas/export/data");
        }
    }
}
