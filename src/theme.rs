//! Colors and styles, optionally overridden by `~/.config/clils/theme.toml`.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::OnceLock;

use ratatui::style::Color;
use ratatui::widgets::BorderType;
use serde::Deserialize;

/// The built-in theme, in the format of the theme file. Printed by
/// `clils --print-theme`; a test keeps it in sync with the `Default` impls.
pub const DEFAULT_TOML: &str = r##"# clils theme. Save as ~/.config/clils/theme.toml and restart clils.
# Every key is optional: anything left out keeps its built-in value.

[ui]
# Interface colors. Each one is either a terminal color name, which follows
# your terminal's palette (black, red, green, yellow, blue, magenta, cyan,
# gray, darkgray, lightred, lightgreen, lightyellow, lightblue, lightmagenta,
# lightcyan, white), a palette index ("0" to "255"), or an exact "#rrggbb".
accent = "cyan"          # cursor, button keys, current folder, dialogs
accent_text = "black"    # text drawn on top of accent, marked and error colors
marked = "yellow"        # marked items and operations in progress
error = "red"            # errors, "no access", the read-only badge
success = "green"        # confirmation messages
dim = "darkgray"         # secondary text: types, hints, column titles
button = "darkgray"      # background of buttons and text inputs
button_text = "white"    # text of buttons and text inputs
# Frame around the item under the cursor: thick, rounded, plain, double or none.
cursor_border = "thick"

[icons]
# Icons are drawn as images, so these must be exact "#rrggbb" colors.
folder = "#F6C142"        # front of the folder
folder_shade = "#D4941A"  # tab and back of the folder
paper = "#E8EBF0"         # the sheet of file icons
paper_shade = "#B4BBC8"   # folded corner and placeholder lines
# Color band (or text lines) that tells file types apart.
image = "#4CAF7A"
video = "#B06AD9"
audio = "#E07B39"
text = "#5B9BD5"
archive = "#C9A227"
pdf = "#D94B4B"
other = "#8A93A3"
lock = "#E04A4A"          # padlock on items you cannot read
"##;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct UiColor(pub Color);

impl TryFrom<String> for UiColor {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Color::from_str(s.trim())
            .map(UiColor)
            .map_err(|_| format!("“{s}” is not a color name, a palette index or #rrggbb"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub struct Rgb(pub [u8; 3]);

impl TryFrom<String> for Rgb {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        let hex = s.trim().strip_prefix('#').unwrap_or("");
        let value = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6);
        match value {
            Some(v) => Ok(Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8])),
            None => Err(format!("“{s}” must be an exact color like #F6C142")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Border {
    Thick,
    Rounded,
    Plain,
    Double,
    None,
}

impl Border {
    pub fn border_type(self) -> Option<BorderType> {
        match self {
            Border::Thick => Some(BorderType::Thick),
            Border::Rounded => Some(BorderType::Rounded),
            Border::Plain => Some(BorderType::Plain),
            Border::Double => Some(BorderType::Double),
            Border::None => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    pub accent: UiColor,
    pub accent_text: UiColor,
    pub marked: UiColor,
    pub error: UiColor,
    pub success: UiColor,
    pub dim: UiColor,
    pub button: UiColor,
    pub button_text: UiColor,
    pub cursor_border: Border,
}

impl Default for Ui {
    fn default() -> Self {
        Ui {
            accent: UiColor(Color::Cyan),
            accent_text: UiColor(Color::Black),
            marked: UiColor(Color::Yellow),
            error: UiColor(Color::Red),
            success: UiColor(Color::Green),
            dim: UiColor(Color::DarkGray),
            button: UiColor(Color::DarkGray),
            button_text: UiColor(Color::White),
            cursor_border: Border::Thick,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Icons {
    pub folder: Rgb,
    pub folder_shade: Rgb,
    pub paper: Rgb,
    pub paper_shade: Rgb,
    pub image: Rgb,
    pub video: Rgb,
    pub audio: Rgb,
    pub text: Rgb,
    pub archive: Rgb,
    pub pdf: Rgb,
    pub other: Rgb,
    pub lock: Rgb,
}

impl Default for Icons {
    fn default() -> Self {
        Icons {
            folder: Rgb([0xF6, 0xC1, 0x42]),
            folder_shade: Rgb([0xD4, 0x94, 0x1A]),
            paper: Rgb([0xE8, 0xEB, 0xF0]),
            paper_shade: Rgb([0xB4, 0xBB, 0xC8]),
            image: Rgb([0x4C, 0xAF, 0x7A]),
            video: Rgb([0xB0, 0x6A, 0xD9]),
            audio: Rgb([0xE0, 0x7B, 0x39]),
            text: Rgb([0x5B, 0x9B, 0xD5]),
            archive: Rgb([0xC9, 0xA2, 0x27]),
            pdf: Rgb([0xD9, 0x4B, 0x4B]),
            other: Rgb([0x8A, 0x93, 0xA3]),
            lock: Rgb([0xE0, 0x4A, 0x4A]),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub ui: Ui,
    pub icons: Icons,
}

static THEME: OnceLock<Theme> = OnceLock::new();

/// The active theme (the built-in one until [`load`] has run).
pub fn get() -> &'static Theme {
    THEME.get_or_init(Theme::default)
}

pub fn file() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("clils").join("theme.toml"))
}

/// Reads the theme file, if there is one. Must be called before the first
/// [`get`]. On a broken file the built-in theme is used and the problem is
/// returned so it can be shown to the user.
pub fn load() -> Result<(), String> {
    let Some(path) = file() else { return Ok(()) };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    match toml::from_str::<Theme>(&text) {
        Ok(theme) => {
            let _ = THEME.set(theme);
            Ok(())
        }
        Err(e) => Err(format!("{}:\n{}", path.display(), e.to_string().trim_end())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_defaults_match_the_built_in_theme() {
        let parsed: Theme = toml::from_str(DEFAULT_TOML).expect("DEFAULT_TOML must parse");
        assert_eq!(parsed, Theme::default());
    }

    #[test]
    fn partial_files_keep_the_other_defaults() {
        let t: Theme = toml::from_str("[ui]\naccent = \"#ff8800\"\ncursor_border = \"none\"").unwrap();
        assert_eq!(t.ui.accent, UiColor(Color::Rgb(0xff, 0x88, 0x00)));
        assert_eq!(t.ui.cursor_border, Border::None);
        assert_eq!(t.ui.marked, Ui::default().marked);
        assert_eq!(t.icons, Icons::default());
    }

    #[test]
    fn typos_and_bad_colors_are_rejected() {
        assert!(toml::from_str::<Theme>("[ui]\nacent = \"red\"").is_err());
        assert!(toml::from_str::<Theme>("[ui]\naccent = \"reddish\"").is_err());
        assert!(toml::from_str::<Theme>("[icons]\nfolder = \"yellow\"").is_err());
    }
}
