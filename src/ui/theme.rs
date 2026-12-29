//! Themes: a name and eight colours each for light and dark, from `assets/themes/` in the binary and `~/.arch-os/themes`.

use std::path::Path;

use libm::{cbrt, pow};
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
    light: Option<Colors>,
    /// Files of 2.6 and earlier have `colors` alone.
    #[serde(alias = "colors")]
    dark: Option<Colors>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// The file name without `.yaml`, which settings.yaml stores.
    pub id: String,
    pub name: String,
    light: Colors,
    dark: Colors,
}

/// The id of the theme that takes its accent from the desktop, the first of the list.
pub const DEFAULT: &str = "default";

impl Theme {
    /// Its colours for light or dark, with the accent the desktop asks for in the default.
    pub fn colors(&self, light: bool, accent: Option<[f64; 3]>) -> Colors {
        let mut colors = if light { self.light } else { self.dark };
        if let (DEFAULT, Some(accent)) = (&*self.id, accent) {
            colors.accent = legible(accent, light);
        }
        colors
    }
}

/// A channel of sRGB as an amount of light.
fn linear(c: f64) -> f64 {
    match c <= 0.04045 {
        true => c / 12.92,
        false => pow((c + 0.055) / 1.055, 2.4),
    }
}

/// An accent as text on a light or a dark background: its lightness in Oklab held below or above
/// a bound, as `adw_rgba_to_standalone` of libadwaita does.
fn legible(accent: [f64; 3], light: bool) -> Rgb {
    let [r, g, b] = accent.map(linear);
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
    "default",
    "ayu",
    "catppuccin",
    "dracula",
    "everforest",
    "github",
    "gruvbox",
    "kanagawa",
    "monokai-pro",
    "nord",
    "one",
    "rose-pine",
    "solarized",
    "tokyo-night",
];

fn parse(id: &str, src: &str) -> Result<Theme, String> {
    let file: File = serde_saphyr::from_str(src).map_err(|e| e.to_string())?;
    let one = file.light.or(file.dark).ok_or("neither light nor dark")?;
    Ok(Theme {
        id: id.to_string(),
        name: file.name,
        light: one,
        dark: file.dark.unwrap_or(one),
    })
}

/// Built-in themes, the default first, and the user's, a user file replacing the built-in of its
/// id. The second list names the skipped user files and why.
pub fn all() -> (Vec<Theme>, Vec<String>) {
    with_those_of(&crate::paths::themes())
}

fn with_those_of(folder: &Path) -> (Vec<Theme>, Vec<String>) {
    let built_in = BUILT_IN.iter().map(|(id, text)| parse(id, text));
    let mut themes: Vec<Theme> = built_in.map(|t| t.expect("built-in theme")).collect();
    let mut skipped = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(folder)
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
        let read = match &*id {
            DEFAULT => Err("the id of the default theme".to_string()),
            _ => std::fs::read_to_string(&path).map_err(|e| e.to_string()),
        };
        match read.and_then(|s| parse(&id, &s)) {
            Ok(theme) => {
                themes.retain(|t| t.id != theme.id);
                themes.push(theme);
            }
            Err(e) => skipped.push(format!("{}: {e}", crate::paths::shown(&path))),
        }
    }
    (themes, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::testing::TestPath;

    /// As WCAG measures it, from 1 to 21.
    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let light = |Rgb(r, g, b): Rgb| {
            let [r, g, b] = [r, g, b].map(|c| linear(f64::from(c) / 255.0));
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    fn built_in(id: &str) -> Theme {
        let (_, text) = BUILT_IN.iter().find(|(known, _)| *known == id).unwrap();
        parse(id, text).unwrap()
    }

    #[test]
    fn every_file_of_themes_is_built_in() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/themes");
        let files = std::fs::read_dir(folder).unwrap();
        let name = |entry: std::io::Result<std::fs::DirEntry>| entry.unwrap().file_name();
        let mut files: Vec<_> = files
            .map(|entry| name(entry).into_string().unwrap())
            .collect();
        files.sort();
        let mut listed: Vec<_> = BUILT_IN
            .iter()
            .map(|(id, _)| format!("{id}.yaml"))
            .collect();
        listed.sort();
        assert_eq!(listed, files);
        assert_eq!(BUILT_IN[0].0, DEFAULT);
    }

    #[test]
    fn every_built_in_theme_is_legible_in_light_and_in_dark() {
        const BLACK: Rgb = Rgb(0, 0, 0);
        const WHITE: Rgb = Rgb(255, 255, 255);
        for (id, _) in BUILT_IN {
            for (light, near, far) in [(true, WHITE, BLACK), (false, BLACK, WHITE)] {
                let colors = built_in(id).colors(light, None);
                let on = |tone| contrast(tone, colors.background);
                assert!(on(near) < on(far), "{id}: light {light}");
                for (tone, least) in [
                    (colors.text, 4.5),
                    (colors.accent, 4.5),
                    (colors.muted, 3.0),
                ] {
                    assert!(on(tone) >= least, "{id}: {tone:?}");
                }
            }
        }
    }

    /// The accents of GNOME, each with what libadwaita 1.10 makes of it in dark and in light.
    #[test]
    fn every_accent_of_the_desktop_is_that_of_libadwaita_legible_and_in_the_default_alone() {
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
            let asked = Some([r, g, b].map(|c| f64::from(c) / 255.0));
            for (light, shown) in [(false, dark), (true, light)] {
                let colors = built_in(DEFAULT).colors(light, asked);
                assert_eq!(colors.accent, shown, "{accent:?}");
                for behind in [colors.background, colors.surface] {
                    assert!(contrast(shown, behind) >= 4.5, "{accent:?}");
                }
                for (id, _) in &BUILT_IN[1..] {
                    let theme = built_in(id);
                    assert_eq!(
                        theme.colors(light, asked),
                        theme.colors(light, None),
                        "{id}"
                    );
                }
            }
        }
    }

    /// GNOME's own accent is blue, so the default looks as the desktop does out of the box.
    #[test]
    fn without_an_accent_the_desktop_has_that_of_gnome() {
        let blue = Some([0x35, 0x84, 0xE4].map(|c| f64::from(c) / 255.0));
        for light in [false, true] {
            let theme = built_in(DEFAULT);
            assert_eq!(theme.colors(light, blue), theme.colors(light, None));
        }
    }

    #[test]
    fn a_file_with_one_set_of_colours_shows_it_in_both_modes() {
        let set = |key: &str, base: &str| {
            let slots = "background surface muted text accent success warning error".split(' ');
            let slots: String = slots
                .map(|slot| format!("  {slot}: \"{base}\"\n"))
                .collect();
            format!("{key}:\n{slots}")
        };
        let (white, black) = ("#FFFFFF", "#000000");
        let shown = |sets: &[String]| {
            let theme = parse("mine", &format!("name: Mine\n{}", sets.concat()))?;
            Ok([true, false].map(|light| theme.colors(light, None).background))
        };
        let [bright, dim] = [white, black].map(|hex| parse_hex(hex).unwrap());
        for (sets, light, dark) in [
            (vec![set("light", white), set("dark", black)], bright, dim),
            (vec![set("light", white)], bright, bright),
            (vec![set("dark", black)], dim, dim),
            // As 2.6 and earlier read it.
            (vec![set("colors", white)], bright, bright),
        ] {
            assert_eq!(shown(&sets), Ok([light, dark]), "{sets:?}");
        }
        let none: Result<_, String> = shown(&[]);
        assert_eq!(none, Err("neither light nor dark".into()));
        for bad in [set("dusk", white), set("light", "white"), "light:\n".into()] {
            assert!(shown(std::slice::from_ref(&bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_file_replaces_any_built_in_theme_but_the_default() {
        let folder = TestPath::new("themes");
        std::fs::create_dir(&*folder).unwrap();
        let dracula = BUILT_IN.iter().find(|(id, _)| *id == "dracula").unwrap().1;
        for id in [DEFAULT, "nord", "light"] {
            std::fs::write(folder.join(format!("{id}.yaml")), dracula).unwrap();
        }
        let (themes, skipped) = with_those_of(&folder);
        assert_eq!(themes.len(), BUILT_IN.len() + 1);
        assert_eq!(themes[0], built_in(DEFAULT));
        let nord = themes.iter().find(|theme| theme.id == "nord").unwrap();
        assert_eq!(
            nord.colors(true, None),
            built_in("dracula").colors(true, None)
        );
        assert_eq!(skipped.len(), 1, "{skipped:?}");
    }
}
