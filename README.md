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
- **Permission aware**: every action is checked first, and when it is not
  allowed a dialog explains why (which folder, its owner and mode). Read-only
  folders are flagged and unreadable items show a padlock.
- **Progress and cancel** for long copies, moves and deletions.
- **Filter as you type**, go to a path with Tab completion, and bookmarks.
- **Automatic reload** when the current folder changes on disk.
- **Network locations**: `sftp://`, `smb://`, `nfs://` and anything else GVfs
  can mount.
- Folders and file types have icons drawn by the program itself, so no special
  font is needed. Every file shows its MIME type.

## Requirements

clils runs on Linux. To build it you need a recent stable Rust toolchain (the
crate uses the 2024 edition).

These tools are optional; a feature is simply unavailable without its tool:

| Tool | Used for |
| --- | --- |
| `ffmpeg` | video thumbnails |
| ImageMagick (`magick`) | PDF, SVG and other formats the built-in decoders don't handle |
| `bsdtar` (libarchive) | compress and extract |
| `gio` with GVfs (`gvfs`, `gvfs-smb`, `gvfs-nfs`) and its FUSE mount | network locations |
| `xdg-open` | opening files with the default application |

For real thumbnails your terminal must support sixel (foot, WezTerm…), the kitty graphics protocol (kitty, Ghostty) or iTerm2 inline
images. Anywhere else clils falls back to half blocks.

## Install

```sh
git clone https://github.com/prietus/clils
cd clils
cargo install --path .
```

Or build without installing: `cargo build --release` leaves the binary in
`target/release/clils`.

## Usage

```
clils [OPTIONS] [FOLDER | ADDRESS]

  -l, --list                start in the compact list view
  -p, --protocol <auto|sixel|kitty|blocks|iterm2>
                            force an image protocol
  --cwd-file <FILE>         on exit, write the last folder to FILE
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

Things that differ on network folders: automatic reload may not work (use F5),
thumbnails download whole files, and the trash is usually unavailable (use
`D`).

## Files

- Thumbnail cache: `~/.cache/clils/thumbs`
- Bookmarks: `~/.config/clils/bookmarks`

Pasting never overwrites: a name that already exists gets a ` (copy)` suffix.

## License

BSD 3-Clause. See [LICENSE](LICENSE).
