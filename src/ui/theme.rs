//! Themes: a name and eight colours, from `assets/themes/` in the binary and `~/.arch-os/themes`.

use libm::{cbrt, pow};
use serde::{Deserialize, Deserializer};

use super::portal::Desktop;
use crate::i18n::t;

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

impl Theme {
    pub fn label(&self) -> &str {
        match &*self.id {
            AUTO => t("Automatic"),
            LIGHT => t("Light"),
            DARK => t("Dark"),
            _ => &self.name,
        }
    }
}

/// The default, light or dark as the desktop.
pub const AUTO: &str = "auto";
pub const LIGHT: &str = "light";
pub const DARK: &str = "dark";

/// How many themes take something from the desktop. They are the first of the list.
pub const OF_DESKTOP: usize = 3;

/// GNOME's palettes with the accent the desktop asks for.
pub fn of_desktop(desktop: &Desktop) -> [Theme; OF_DESKTOP] {
    [(AUTO, desktop.light), (LIGHT, true), (DARK, false)].map(|(id, light)| {
        let mut theme = built_in(if light { LIGHT } else { DARK });
        if let Some(accent) = desktop.accent {
            theme.colors.accent = legible(accent, light);
        }
        theme.id = id.into();
        theme
    })
}

/// An accent as text on a light or a dark background: its lightness in Oklab held below or above
/// a bound, as `adw_rgba_to_standalone` of libadwaita does.
fn legible(accent: [f64; 3], light: bool) -> Rgb {
    let [r, g, b] = accent.map(|c| match c <= 0.04045 {
        true => c / 12.92,
        false => pow((c + 0.055) / 1.055, 2.4),
    });
    let l = cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    let m = cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    let s = cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    let lightness = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let green_red = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let blue_yellow = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let lightness = match light {
        true => lightness.min(0.5),
        false => lightness.max(0.85),
    };
    let l = (lightness + 0.3963377774 * green_red + 0.2158037573 * blue_yellow).powi(3);
    let m = (lightness - 0.1055613458 * green_red - 0.0638541728 * blue_yellow).powi(3);
    let s = (lightness - 0.0894841775 * green_red - 1.2914855480 * blue_yellow).powi(3);
    let [r, g, b] = [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
    .map(|c| {
        let c = match c <= 0.0031308 {
            true => c * 12.92,
            false => 1.055 * pow(c, 1.0 / 2.4) - 0.055,
        };
        (c.clamp(0.0, 1.0) * 255.0).round() as u8
    });
    Rgb(r, g, b)
}

/// The files of `assets/themes/` by id, each with its text.
macro_rules! files {
    ($($id:literal,)*) => {
        &[$(($id, include_str!(concat!("../../assets/themes/", $id, ".yaml")))),*]
    };
}

const BUILT_IN: &[(&str, &str)] = files![
    "catppuccin-latte",
    "catppuccin-mocha",
    "dark",
    "dracula",
    "gruvbox-dark",
    "gruvbox-light",
    "light",
    "nord",
];

fn parse(id: &str, src: &str) -> Result<Theme, String> {
    let f: File = serde_saphyr::from_str(src).map_err(|e| e.to_string())?;
    Ok(Theme {
        id: id.to_string(),
        name: f.name,
        colors: f.colors,
    })
}

fn built_in(id: &str) -> Theme {
    let file = BUILT_IN.iter().find(|(known, _)| *known == id);
    let (_, text) = file.expect("built-in theme");
    parse(id, text).expect("built-in theme")
}

/// Those of the desktop, then built-in themes and the user's, by name, a user file replacing the
/// built-in of its id. The second list names the skipped user files and why.
pub fn all() -> (Vec<Theme>, Vec<String>) {
    let of_desktop = of_desktop(&Desktop::default());
    let reserved = |id: &str| of_desktop.iter().any(|theme| theme.id == id);
    let named = BUILT_IN.iter().filter(|(id, _)| !reserved(id));
    let mut themes: Vec<Theme> = named.map(|(id, _)| built_in(id)).collect();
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
        let read = match reserved(&id) {
            true => Err("the id of a theme that follows the desktop".to_string()),
            false => std::fs::read_to_string(&path).map_err(|e| e.to_string()),
        };
        match read.and_then(|s| parse(&id, &s)) {
            Ok(theme) => {
                themes.retain(|t| t.id != theme.id);
                themes.push(theme);
            }
            Err(e) => skipped.push(format!("{}: {e}", crate::paths::shown(&path))),
        }
    }
    themes.sort_by_key(|t| t.name.to_lowercase());
    themes.splice(..0, of_desktop);
    (themes, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_of_themes_is_built_in_and_reads() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/themes");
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

    /// As WCAG measures it, from 1 to 21.
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let light = |Rgb(r, g, b): Rgb| {
            let [r, g, b] = [r, g, b].map(|c| match f64::from(c) / 255.0 {
                c if c <= 0.04045 => c / 12.92,
                c => ((c + 0.055) / 1.055).powf(2.4),
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_and_accent_of_every_built_in_theme_are_legible() {
        for (id, text) in BUILT_IN {
            let colors = parse(id, text).unwrap().colors;
            for tone in [colors.text, colors.accent] {
                assert!(contrast(tone, colors.background) >= 4.5, "{id}: {tone:?}");
            }
        }
    }

    /// The accents of GNOME, each with what libadwaita 1.10 makes of it in dark and in light.
    #[test]
    fn every_accent_of_the_desktop_is_that_of_libadwaita_and_legible() {
        let accents = [
            ["#3584E4", "#81D0FF", "#0461BE"],
            ["#2190A4", "#7BDFF4", "#007184"],
            ["#3A944A", "#8DE698", "#15772E"],
            ["#C88800", "#FFC057", "#905300"],
            ["#ED5B00", "#FF9C5B", "#B62200"],
            ["#E62D42", "#FF888C", "#C00023"],
            ["#D56199", "#FFA0D8", "#A2326C"],
            ["#9141AC", "#FBA7FF", "#8939A4"],
            ["#6F8396", "#BBD1E5", "#526678"],
        ];
        for accent in accents {
            let [Rgb(r, g, b), dark, light] = accent.map(|hex| parse_hex(hex).unwrap());
            for (light, shown) in [(false, dark), (true, light)] {
                let desktop = Desktop {
                    light,
                    accent: Some([r, g, b].map(|c| f64::from(c) / 255.0)),
                    ..Desktop::default()
                };
                let themes = of_desktop(&desktop);
                let chosen = themes
                    .iter()
                    .find(|t| t.id == if light { LIGHT } else { DARK });
                assert_eq!(themes[0].colors, chosen.unwrap().colors);
                let colors = themes[0].colors;
                assert_eq!(colors.accent, shown, "{accent:?}");
                for behind in [colors.background, colors.surface] {
                    assert!(contrast(shown, behind) >= 4.5, "{accent:?}");
                }
            }
        }
    }

    /// GNOME's own accent is blue, so its two themes look as the desktop does out of the box.
    #[test]
    fn without_an_accent_the_desktop_has_that_of_gnome() {
        for light in [false, true] {
            let accent = Some([0x35, 0x84, 0xE4].map(|c| f64::from(c) / 255.0));
            let [with, without] = [accent, None].map(|accent| {
                let text = 1.0;
                of_desktop(&Desktop {
                    text,
                    light,
                    accent,
                })
            });
            assert_eq!(with, without);
        }
    }
}
