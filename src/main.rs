//! clils — a terminal file browser with thumbnails.

mod app;
mod archive;
mod entry;
mod fsops;
mod icons;
mod remote;
mod theme;
mod thumbs;
mod ui;

use std::io::{self, stdout};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, BeginSynchronizedUpdate, Clear, ClearType,
    EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui_image::picker::{Capability, Picker, ProtocolType};

use app::App;

const USAGE: &str = r#"clils — a terminal file browser with thumbnails

Usage: clils [OPTIONS] [FOLDER | ADDRESS]

ADDRESS is a network location such as sftp://user@host/path,
smb://host/share or nfs://host/path (opened through GVfs on Linux and
through the system's mount tools and sshfs on macOS).

Options:
  -p, --protocol <auto|sixel|kitty|blocks|iterm2>
                 image protocol (default: auto, detected)
  -l, --list     start in the compact list view (t switches views)
  --cwd-file <FILE>
                 on exit, write the last folder to FILE (see below)
  --print-theme  print the built-in theme, to use as a starting point
  -h, --help     show this help

Press ? inside the program to see the key bindings.

Colors can be changed in ~/.config/clils/theme.toml; create it with:

  clils --print-theme > ~/.config/clils/theme.toml

To leave your shell in the folder you were browsing, add this to ~/.zshrc
or ~/.bashrc and start the browser with `cl`:

  cl() {
    local f; f=$(mktemp) || return
    clils --cwd-file "$f" "$@"
    [ -s "$f" ] && cd -- "$(cat "$f")"
    rm -f -- "$f"
  }"#;

struct Options {
    dir: PathBuf,
    protocol: Option<ProtocolType>,
    cwd_file: Option<PathBuf>,
    list: bool,
    uri: Option<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut dir = None;
    let mut protocol = None;
    let mut cwd_file = None;
    let mut list = false;
    let mut uri = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "--cwd-file" => {
                cwd_file = Some(PathBuf::from(args.next().ok_or("missing value for --cwd-file")?));
            }
            "--print-theme" => {
                print!("{}", theme::DEFAULT_TOML);
                std::process::exit(0);
            }
            "-l" | "--list" => list = true,
            "-p" | "--protocol" => {
                let v = args.next().ok_or("missing value for --protocol")?;
                protocol = match v.as_str() {
                    "auto" => None,
                    "sixel" => Some(ProtocolType::Sixel),
                    "kitty" => Some(ProtocolType::Kitty),
                    "blocks" | "halfblocks" => Some(ProtocolType::Halfblocks),
                    "iterm2" => Some(ProtocolType::Iterm2),
                    other => return Err(format!("unknown protocol: {other}")),
                };
            }
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option: {s}")),
            s if remote::is_uri(s) => uri = Some(a),
            _ => dir = Some(PathBuf::from(a)),
        }
    }
    let dir = match dir {
        Some(d) => d,
        // A network address is opened from the home folder.
        None if uri.is_some() => dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let dir = std::fs::canonicalize(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    Ok(Options { dir, protocol, cwd_file, list, uri })
}

fn restore() {
    let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
    ratatui::restore();
}

fn main() -> io::Result<()> {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("clils: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };

    // Before any drawing: icons and the interface read the theme.
    let theme_error = theme::load().err();

    let mut terminal = ratatui::init();
    // Detection must happen before we start reading events.
    let mut picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    if let Some(p) = opts.protocol {
        picker.set_protocol_type(p);
    }
    let bg = picker.capabilities().iter().find_map(|c| match c {
        Capability::Background(r, g, b) => Some([*r, *g, *b]),
        _ => None,
    });
    execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste);
        hook(info);
    }));

    let (tx, rx) = mpsc::channel();
    let mut app = App::new(opts.dir, picker, bg, tx);
    app.set_list_view(opts.list);
    if let Some(e) = theme_error {
        let mut lines = vec!["The built-in theme is being used because of an error in".to_string()];
        lines.extend(e.lines().map(str::to_owned));
        app.alert("Theme not loaded", lines);
    }
    if let Some(uri) = &opts.uri {
        app.open_uri(uri);
    }

    let mut dirty = true;
    let result = loop {
        while let Ok(msg) = rx.try_recv() {
            app.on_msg(msg);
            dirty = true;
        }
        if dirty {
            // Sixel and iTerm2 paint pixels the terminal does not erase when the
            // cells underneath change: after a layout change we must wipe and
            // repaint everything. This happens inside a synchronized update to
            // avoid flicker. (Terminal::clear is not used because it queries the
            // cursor position, and that reply would mix with pending key input.)
            let wipe = std::mem::take(&mut app.needs_clear)
                && matches!(
                    app.picker.protocol_type(),
                    ProtocolType::Sixel | ProtocolType::Iterm2
                );
            if wipe {
                let _ = execute!(stdout(), BeginSynchronizedUpdate, Clear(ClearType::All));
                // Two swaps leave the previous frame's buffer blank.
                terminal.swap_buffers();
                terminal.swap_buffers();
            }
            let drawn = terminal.draw(|f| ui::draw(f, &mut app)).map(|_| ());
            if wipe {
                let _ = execute!(stdout(), EndSynchronizedUpdate);
            }
            if let Err(e) = drawn {
                break Err(e);
            }
            dirty = false;
        }
        match event::poll(Duration::from_millis(40)) {
            Ok(true) => loop {
                match event::read() {
                    Ok(Event::Key(k)) => app.on_key(k),
                    Ok(Event::Mouse(m)) => app.on_mouse(m),
                    Ok(Event::Paste(s)) => app.on_paste(&s),
                    Ok(Event::Resize(..)) => app.needs_clear = true,
                    Ok(_) => {}
                    Err(e) => {
                        restore();
                        return Err(e);
                    }
                }
                dirty = true;
                if !matches!(event::poll(Duration::ZERO), Ok(true)) {
                    break;
                }
            },
            Ok(false) => {}
            Err(e) => break Err(e),
        }
        if let Some(uri) = app.pending_mount.take() {
            // Hand the terminal to the mount tool so it can ask for credentials.
            let _ = execute!(
                stdout(),
                DisableMouseCapture,
                DisableBracketedPaste,
                LeaveAlternateScreen
            );
            let _ = disable_raw_mode();
            let ok = remote::mount_interactive(&uri);
            let _ = enable_raw_mode();
            let _ = execute!(
                stdout(),
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste,
                Clear(ClearType::All)
            );
            terminal.swap_buffers();
            terminal.swap_buffers();
            let _ = terminal.hide_cursor();
            app.finish_mount(&uri, ok);
            dirty = true;
        }
        if app.tick() {
            dirty = true;
        }
        if app.quit {
            break Ok(());
        }
    };
    restore();
    if let Some(file) = &opts.cwd_file {
        if let Err(e) = std::fs::write(file, app.cwd.as_os_str().as_encoded_bytes()) {
            eprintln!("clils: {}: {e}", file.display());
        }
    }
    result
}
