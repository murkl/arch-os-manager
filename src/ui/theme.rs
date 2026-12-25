//! Themes: a name and eight colours, from `src/assets/themes/` in the binary and `~/.arch-os/themes`.

use serde::{Deserialize, Deserializer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Rgb, D::Error> {
        let s = String::deserialize(d)?;
        parse_hex(&s).ok_or_else(|| serde::de::Error::custom(format!("{s} is not #RRGGBB")))
    }
}

fn parse_hex(s: &str) -> Option<Rgb> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some(Rgb(byte(0)?, byte(2)?, byte(4)?))
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Colors {
    pub background: Rgb,
    pub surface: Rgb,
    pub muted: Rgb,
    pub text: Rgb,
    pub accent: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    colors: Colors,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// The file name without `.yaml`, which settings.yaml stores.
    pub id: String,
    pub name: String,
    pub colors: Colors,
}

pub const DEFAULT: &str = "nord";

/// The files of `src/assets/themes/` by id, each with its text.
macro_rules! built_in {
    ($($id:literal,)*) => {
        &[$(($id, include_str!(concat!("../assets/themes/", $id, ".yaml")))),*]
    };
}

const BUILT_IN: &[(&str, &str)] = built_in![
    "adwaita-dark",
    "adwaita-light",
    "ayu-mirage",
    "catppuccin-frappe",
    "catppuccin-latte",
    "catppuccin-macchiato",
    "catppuccin-mocha",
    "dracula",
    "everforest",
    "github-dark",
    "gruvbox-dark",
    "gruvbox-light",
    "kanagawa",
    "monokai-pro",
    "nightfox",
    "nord-light",
    "nord",
    "one-dark",
    "palenight",
    "rose-pine",
    "solarized-dark",
    "solarized-light",
    "tokyo-night",
];

fn parse(id: &str, src: &str) -> Result<Theme, String> {
    let f: File = serde_saphyr::from_str(src).map_err(|e| e.to_string())?;
    Ok(Theme {
        id: id.to_string(),
        name: f.name,
        colors: f.colors,
    })
}

/// Built-in themes and the user's, by name, a user file replacing the built-in of its id. The
/// second list names the skipped user files and why.
pub fn all() -> (Vec<Theme>, Vec<String>) {
    let mut themes: Vec<Theme> = BUILT_IN
        .iter()
        .map(|(id, text)| parse(id, text).expect("built-in theme"))
        .collect();
    let mut skipped = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(crate::paths::themes())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
        .collect();
    files.sort();
    for path in files {
        let id = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        match std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|s| parse(&id, &s))
        {
            Ok(theme) => {
                themes.retain(|t| t.id != theme.id);
                themes.push(theme);
            }
            Err(e) => skipped.push(format!("{}: {e}", crate::paths::shown(&path))),
        }
    }
    themes.sort_by_key(|t| t.name.to_lowercase());
    (themes, skipped)
}

#[cfg(test)]
mod tests {
    use super::{BUILT_IN, parse};

    #[test]
    fn every_file_of_themes_is_built_in_and_reads() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/src/assets/themes");
        let mut files: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        let listed: Vec<String> = BUILT_IN
            .iter()
            .map(|(id, _)| format!("{id}.yaml"))
            .collect();
        assert_eq!(listed, files);
        for (id, text) in BUILT_IN {
            parse(id, text).unwrap_or_else(|e| panic!("{id}: {e}"));
        }
    }
}
