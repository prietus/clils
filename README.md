# clils

A terminal file browser with thumbnails. It works like a graphical file
manager — a grid of thumbnails, clickable items, a toolbar — but runs in
your terminal.

![clils filtering a folder, browsing thumbnails and opening the large preview](docs/demo.gif)

## Features

- **Thumbnails** for images, videos and PDFs, drawn with sixel, the kitty
  graphics protocol, iTerm2 inline images or Unicode half blocks. The protocol
  is detected automatically.
- **Two views**: a thumbnail grid and a compact list with type, size, date and
  permission columns. Click a column title to sort by it.
- **Large preview** of the selected item: images, a video frame, PDF pages,
  text files and folder listings.
- **Mouse support**: click to select, double-click to open, Ctrl+click or
  right-click to mark several items, wheel to scroll. The path at the top and
  the buttons at the bottom are clickable too.
- **File operations** on one item or a multi-selection: copy, cut, paste, move
  to trash, delete, rename, new folder, compress and extract.
- **Drag and drop**: drag items onto a folder or onto a part of the path to
  move them (Ctrl copies), drop files from another application to copy or move
  them into the current folder, and drag the selection out through a helper
  window.
- **Permission aware**: every action is checked first, and when it is not
  allowed a dialog explains why (which folder, its owner and mode). Read-only
  folders are flagged and unreadable items show a padlock.
- **Progress and cancel** for long copies, moves and deletions.
- **Filter as you type**, go to a path with Tab completion, and bookmarks.
- **Automatic reload** when the current folder changes on disk.
- **Network locations**: `sftp://`, `smb://`, `nfs://` and more, through GVfs
  on Linux and the system's mount tools on macOS.
- Folders and file types have icons drawn by the program itself, so no special
  font is needed. Every file shows its MIME type.

## Requirements

clils runs on Linux and macOS. To build it you need a recent stable Rust
toolchain (the crate uses the 2024 edition).

These tools are optional; a feature is simply unavailable without its tool:

| Tool | Used for |
| --- | --- |
| `ffmpeg` | video thumbnails |
| ImageMagick (`magick`) | PDF, SVG and other formats the built-in decoders don't handle |
| `bsdtar` (libarchive) | compress and extract (part of macOS) |
| `gio` with GVfs (`gvfs`, `gvfs-smb`, `gvfs-nfs`) and its FUSE mount | network locations on Linux |
| `sshfs`, with macFUSE or FUSE-T | `sftp://` locations on macOS |
| `xdg-open` | opening files with the default application on Linux (macOS uses `open`) |
| `ripdrag` or `dragon-drop` | dragging files out to other applications (optional on macOS, which falls back to the Finder) |

For real thumbnails your terminal must support sixel (foot, WezTerm…), the kitty graphics protocol (kitty, Ghostty) or iTerm2 inline
images (iTerm2). Anywhere else, including macOS's Terminal.app, clils falls
back to half blocks.

## Install

```sh
git clone https://github.com/prietus/clils
cd clils
cargo install --path .
```

Or build without installing: `cargo build --release` leaves the binary in
`target/release/clils`.

On Arch Linux (x86_64 and aarch64) it is in the AUR as
[`clils-git`](https://aur.archlinux.org/packages/clils-git):

```sh
paru -S clils-git    # or yay -S clils-git
```

The same recipe is kept in `packaging/arch/PKGBUILD`.

On macOS it can be installed with Homebrew from the
[`prietus/clils`](https://github.com/prietus/homebrew-clils) tap. There is no
tagged release yet, so the formula builds the current source:

```sh
brew install --HEAD prietus/clils/clils
brew install ffmpeg imagemagick    # optional, for video and PDF thumbnails
```

The same formula is kept in `packaging/homebrew/clils.rb`.

## Usage

```
clils [OPTIONS] [FOLDER | ADDRESS]

  -l, --list                start in the compact list view
  -p, --protocol <auto|sixel|kitty|blocks|iterm2>
                            force an image protocol
  --cwd-file <FILE>         on exit, write the last folder to FILE
  --print-theme             print the built-in theme
  -h, --help                show help
```

`ADDRESS` is a network location such as `sftp://user@host/path`.

### Leave the shell in the folder you were browsing

Add this function to `~/.zshrc` or `~/.bashrc` and start the browser with `cl`:

```sh
cl() {
  local f; f=$(mktemp) || return
  clils --cwd-file "$f" "$@"
  [ -s "$f" ] && cd -- "$(cat "$f")"
  rm -f -- "$f"
}
```

## Keys

| Key | Action |
| --- | --- |
| Arrows, `h` `j` `k` `l` | move (in the list view, left/right go to the parent folder / into a folder) |
| Home, End / `G` | first / last item |
| Enter, double-click | open folder or file |
| Backspace | parent folder |
| Space, Ctrl+click, right-click | mark an item |
| Ctrl+A / Esc | mark all / clear marks, filter or clipboard |
| `c` `x` `v` | copy, cut, paste |
| `d` / Delete | move to trash |
| `D` | delete permanently |
| `r` / F2 | rename |
| `n` | new folder |
| `z` | compress the selection (`.zip`, `.tar.gz`, `.tar.xz`, `.tar.zst`, `.tar`, `.7z`) |
| `e` | extract the selected archives, each into its own folder |
| Tab | large preview; arrows show the previous / next item |
| `t` | switch between grid and list |
| `/` | filter by name |
| `g` | go to a path or network address |
| `b` / `B` | bookmarks / bookmark the current folder |
| `u` | disconnect the current network location |
| `o` | drag the selection out to another application |
| Mouse drag | move items onto a folder or a part of the path (Ctrl copies) |
| `~` | home folder |
| `.` | show hidden files |
| `s` | change sort order (name, date, size) |
| `+` `-` | thumbnail size |
| `i` | switch image protocol |
| F5 | reload |
| Esc (during an operation) | cancel it |
| `?` | help |
| `q` | quit |

## Network locations

Press `g` and type an address:

```
sftp://user@host/path
smb://host/share
nfs://host/path
```

If the server needs a user name, a password or a host-key confirmation, clils
hands the terminal over for the questions and comes back when the connection
is up. A network folder then behaves like any other. Bookmarking one stores
its address, so opening the bookmark reconnects.

On Linux the connection is made by GVfs, so any address `gio mount` accepts
works. On macOS clils uses the system's own tools, which need no extra
software except for `sftp://`:

| Address | macOS tool | Notes |
| --- | --- | --- |
| `sftp://user@host/path` | `sshfs` | needs `sshfs` with macFUSE or FUSE-T |
| `smb://user@host/share` | `mount_smbfs` | the share name is required |
| `nfs://host/exported/folder` | `mount_nfs` | the server must accept connections from unprivileged ports |
| `dav://host/path`, `davs://host/path` | `mount_webdav` | `davs` is WebDAV over HTTPS |
| `ftp://host/path` | `mount_ftp` | read-only |

The connections are mounted under `~/.local/share/clils/mounts` and stay
connected after clils exits, until you press `u` or unmount them.

Things that differ on network folders: automatic reload may not work (use F5),
thumbnails download whole files, and the trash is usually unavailable (use
`D`).

## Drag and drop

- **Inside clils**: press on an item (or on one of several marked items) and
  drag it onto a folder, or onto a part of the path at the top. Releasing moves
  the items there; hold Ctrl to copy instead.
- **Into clils**: drop files from another application on the terminal. The
  terminal passes them on as pasted paths, and clils asks whether to copy or
  move them into the current folder. This needs a terminal that pastes dropped
  files as paths or `file://` URIs.
- **Out of clils**: a terminal program cannot start a drag itself, so `o` opens
  the selection in a small helper window (`ripdrag` or `dragon-drop`) from
  which you drag the files wherever you want. On macOS, without one of those
  helpers, `o` shows the selection in a Finder window to drag from.

## Theme

The interface uses your terminal's named colors by default, so it follows the
terminal theme. To change colors, write the built-in theme to a file and edit
it:

```sh
mkdir -p ~/.config/clils
clils --print-theme > ~/.config/clils/theme.toml
```

The file is commented. `[ui]` sets the interface colors (accent, marked items,
errors, dimmed text, buttons) and the frame around the item under the cursor;
each color is a terminal color name, a palette index or `#rrggbb`. `[icons]`
sets the folder and file-type icon colors, as `#rrggbb`. Every key is optional.
Changes apply the next time clils starts; a mistake in the file is reported at
startup and the built-in theme is used.

## Files

- Thumbnail cache: `~/.cache/clils/thumbs`
- Bookmarks: `~/.config/clils/bookmarks`
- Theme: `~/.config/clils/theme.toml`
- Network mount points (macOS): `~/.local/share/clils/mounts`

The same folders are used on macOS, not `~/Library`; `XDG_CONFIG_HOME`,
`XDG_CACHE_HOME` and `XDG_DATA_HOME` are honored on both systems.

Pasting never overwrites: a name that already exists gets a ` (copy)` suffix.

## License

BSD 3-Clause. See [LICENSE](LICENSE).
