//! The menu entry, icons and units that 2.6 and earlier wrote into the home, where they hide
//! those of the package. Goes with its call in `desktop` once nobody updates from there.

use std::path::Path;

use super::exec::{OrFail, Result, base};

/// What they wrote as an icon, the last ones since 2.6 as the package has them.
const DRAWN: [&str; 4] = [
    include_str!("leftovers/logo-2.0.svg"),
    include_str!("leftovers/icon-2.3.svg"),
    include_str!("../../assets/system-manager.svg"),
    include_str!("../../assets/system-manager-symbolic.svg"),
];

/// Where they put it, below the folder for data.
const DATA: [&str; 3] = [
    "icons/hicolor/scalable/apps/system-manager.svg",
    "icons/hicolor/symbolic/apps/system-manager-symbolic.svg",
    "applications/system-manager.desktop",
];
const UNITS: [&str; 2] = [
    "system-manager-notify.service",
    "system-manager-notify.timer",
];

/// Every line they wrote for the program of the package, besides translations.
const WRITTEN: &str = r#"
[Desktop Entry]
Type=Application
Name=System Manager
Icon=system-manager
Exec="/usr/bin/system-manager" --window
Terminal=false
Categories=System;
StartupWMClass=system-manager
SingleMainWindow=true
X-GNOME-UsesNotifications=true
Comment=Update, maintain and repair Arch Linux
Keywords=update;upgrade;package;pacman;AUR;Flatpak;mirror;clean-up;
[Unit]
Description=Announce system updates
ConditionFileIsExecutable=/usr/bin/system-manager
[Service]
Type=oneshot
ExecStart="/usr/bin/system-manager" notify --new
[Timer]
OnStartupSec=2min
OnUnitActiveSec=1h
OnUnitActiveSec=1d
OnUnitActiveSec=1w
[Install]
WantedBy=timers.target
"#;

/// Whether nobody added or changed a line. A masked unit is an empty one.
fn untouched(file: &Path) -> bool {
    let known = |line: &str| {
        let translated = line.starts_with("Comment[") || line.starts_with("Keywords[");
        translated || WRITTEN.lines().any(|written| written == line)
    };
    std::fs::read_to_string(file)
        .is_ok_and(|text| DRAWN.contains(&&*text) || !text.is_empty() && text.lines().all(known))
}

/// Removes what nobody changed. The timer stays enabled, as its link names the unit alone.
pub fn clear() -> Result {
    let data = base("XDG_DATA_HOME", "/.local/share")?;
    let config = base("XDG_CONFIG_HOME", "/.config")?;
    let units = Path::new(&config).join("systemd/user");
    clear_beside(Path::new("/usr"), Path::new(&data), &units)
}

/// Only what the package has in its place below `usr`, else menu entry and timer would be gone.
fn clear_beside(usr: &Path, data: &Path, units: &Path) -> Result {
    let shared = DATA.map(|file| (data.join(file), usr.join("share").join(file)));
    let services = UNITS.map(|unit| (units.join(unit), usr.join("lib/systemd/user").join(unit)));
    let both = shared.into_iter().chain(services);
    let gone = both.filter(|(own, packaged)| packaged.is_file() && untouched(own));
    let gone: Vec<_> = gone.map(|(own, _)| own).collect();
    // GTK takes an icon from the cache of the theme until the theme is newer.
    let theme = data.join("icons/hicolor");
    if gone.iter().any(|file| file.starts_with(&theme)) {
        let touch = |theme: std::fs::File| theme.set_modified(std::time::SystemTime::now());
        let touched = std::fs::File::open(&theme).and_then(touch);
        touched.or_fail(theme.display())?;
    }
    for file in gone {
        std::fs::remove_file(&file).or_fail(file.display())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::files::testing::TestPath;

    /// An entry, a service and a timer as 2.6 wrote them.
    const ENTRY: &str = r#"[Desktop Entry]
Type=Application
Name=System Manager
Icon=system-manager
Exec="/usr/bin/system-manager" --window
Terminal=false
Categories=System;
StartupWMClass=system-manager
"#;
    const SERVICE: &str = r#"[Unit]
Description=Announce system updates

[Service]
Type=oneshot
ExecStart="/usr/bin/system-manager" notify --new
"#;
    const TIMER: &str = r#"[Unit]
Description=Announce system updates

[Timer]
OnStartupSec=2min
OnUnitActiveSec=1d

[Install]
WantedBy=timers.target
"#;

    /// The files in the order of `DATA` and `UNITS`.
    type Files<'a> = [&'a str; 5];
    const ALL: [bool; 5] = [true; 5];

    /// A home that holds `files`, beside a package that has those `packaged`.
    struct Home(TestPath);

    impl Home {
        fn new(name: &str, files: Files, packaged: [bool; 5]) -> Home {
            let home = Home(TestPath::new(name));
            let write = |file: &Path, text: &str| {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            };
            let there = home.files().into_iter().zip(home.packaged());
            for (((own, package), text), packaged) in there.zip(files).zip(packaged) {
                write(&own, text);
                if packaged {
                    write(&package, "");
                }
            }
            home.theme().set_modified(UNIX_EPOCH).unwrap();
            home
        }

        fn files(&self) -> [std::path::PathBuf; 5] {
            let [a, b, c] = DATA.map(|file| self.0.join("data").join(file));
            let [d, e] = UNITS.map(|unit| self.0.join("units").join(unit));
            [a, b, c, d, e]
        }

        fn packaged(&self) -> [std::path::PathBuf; 5] {
            let [a, b, c] = DATA.map(|file| self.0.join("usr/share").join(file));
            let [d, e] = UNITS.map(|unit| self.0.join("usr/lib/systemd/user").join(unit));
            [a, b, c, d, e]
        }

        fn theme(&self) -> std::fs::File {
            std::fs::File::open(self.0.join("data/icons/hicolor")).unwrap()
        }

        /// Which files stay, and whether the theme counts as changed.
        fn cleared(&self) -> ([bool; 5], bool) {
            let [usr, data, units] = ["usr", "data", "units"].map(|name| self.0.join(name));
            assert!(clear_beside(&usr, &data, &units).is_ok());
            let changed = self.theme().metadata().unwrap().modified().unwrap();
            let changed = changed > UNIX_EPOCH + Duration::from_secs(1);
            (self.files().map(|file| file.exists()), changed)
        }
    }

    #[test]
    fn files_of_earlier_versions_go_unless_they_were_changed() {
        let [logo, icon, coloured, symbolic] = DRAWN;
        let cleared = |files, packaged| Home::new("leftovers", files, packaged).cleared();
        let gone = ([false; 5], true);
        for drawn in [logo, icon, coloured] {
            assert_eq!(cleared([drawn, symbolic, ENTRY, SERVICE, TIMER], ALL), gone);
        }
        let described = "SingleMainWindow=true\nX-GNOME-UsesNotifications=true\n\
            Comment=Update, maintain and repair Arch Linux\nComment[de]=Irgendwas\n\
            Keywords=update;upgrade;package;pacman;AUR;Flatpak;mirror;clean-up;\nKeywords[de]=a;\n";
        let entry = format!("{ENTRY}{described}");
        let condition = "updates\nConditionFileIsExecutable=/usr/bin/system-manager\n";
        let service = SERVICE.replace("updates\n", condition);
        let timer = TIMER.replace("1d", "1h");
        assert_eq!(
            cleared([coloured, symbolic, &entry, &service, &timer], ALL),
            gone
        );

        // Changed by hand, masked, or for a program elsewhere.
        let hidden = format!("{ENTRY}NoDisplay=true\n");
        let [entry, service] = [ENTRY, SERVICE].map(|text| text.replace("/usr/bin", "/opt"));
        let timer = TIMER.replace("1d", "3h");
        for changed in [
            ["<svg/>", "<svg/>", &hidden, "", ""],
            ["<svg/>", "<svg/>", &entry, &service, &timer],
        ] {
            assert_eq!(cleared(changed, ALL), ([true; 5], false));
        }
    }

    #[test]
    fn a_file_the_package_does_not_have_stays() {
        let files = [DRAWN[2], DRAWN[3], ENTRY, SERVICE, TIMER];
        for at in 0..files.len() {
            let mut packaged = [false; 5];
            packaged[at] = true;
            let (left, theme) = Home::new("leftovers-alone", files, packaged).cleared();
            assert_eq!(left, packaged.map(|packaged| !packaged), "{at}");
            assert_eq!(theme, at < 2, "{at}");
        }
    }
}
