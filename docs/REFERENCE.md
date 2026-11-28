# Reference

## Command Line

| Command | Does |
|---|---|
| `system-manager` | Interface in the terminal, else in a window |
| `system-manager --window` | Interface in a window |
| `system-manager <page>` | Opens `upgrade`, `news`, `packages`, `services`, `log`, `cleanup`, `pacnew`, `mirrors`, `firmware`, `repair`, `settings` or `features`, without the splash |
| `system-manager init` | Sets up the menu entry, the update notification and the update indicator |
| `system-manager check` | Prints pending updates like checkupdates, AUR as `aur/name`, Flatpak as `flatpak/id`, an unknown version as `?`. Exit 2 without updates, 1 if a source failed and none had updates |
| `system-manager notify` | Announces pending updates, with `--new` only unannounced ones |

Runs as the user and asks for the sudo password itself. As root only `check` works. `check` and `notify` wait up to an hour for a running update.

## Keys

| Key | Outside a text box | In a text box |
|---|---|---|
| **↑↓**, **j k** | Choose | ↑↓ choose |
| **⇞⇟**, wheel | Scroll | the same |
| **⏎**, **l**, **→** | What the footer names | ⏎ the same, → cursor right |
| **esc** | Back | Close the box |
| **backspace**, **h**, **←** | Back | backspace delete left, ← cursor left |
| **← →**, **h l** | In a yes or no question: choose, the answers side by side as buttons, the one chosen filled, **↑↓** scroll | |
| **f**, **/** | Filter, search in the main menu | typed |
| **g**, **G**, **home**, **end** | First, last | g G typed, home end start and end of the text |
| **q** | Quit | typed |
| **ctrl+c** | Quit, in a run ask to stop | the same |
| **tab** | Run under way: details or compact view. Packages, clean-up: mark. News: read or unread | the same |
| **x** | System log: hide | typed |
| **r** | Main menu: reload | typed |
| **delete** | | Delete right |
| **ctrl+←→** | | Cursor a word left, right |
| **ctrl+backspace**, **ctrl+w** | | Delete the word left |
| **ctrl+u** | | Delete everything left |

The footer names the keys of each page. Held keys repeat only to move or type. Pasted text goes into a text box or the details of a run only.

## Main Menu

The top row shows usage in percent, read every 2 s. `usage: false` hides it.

| Block | In use | Source |
|---|---|---|
| CPU | Busy ticks of the last 2 s | `/proc/stat` |
| RAM | Total minus `MemAvailable` | `/proc/meminfo` |
| Disk | `/` as `df` counts it | `statvfs` |

`success` below 75 %, `warning` below 90 %, else `error`. `?` marks a value not read.

## Packages

The search asks the repositories and, from 3 letters with paru or yay, the AUR, each listed as it answers. Until then a text shows what a shorter one within it found, narrowed to it. A package opens with what the search found, the rest loads behind it.

## Runs

A run shows its step and pacman's progress. **tab** switches to the details: the running command in a box headed by its step, under it the terminal, which names each command above its output after a blank line, in bold as `$ sudo pacman -Syu` and where every key goes to the program. The wheel scrolls back 1000 lines there, in a full-screen program it sends arrows. A program asking for the status, the cursor or the colours gets the theme's text and background, on the Linux console no colours. The log names each command as a `RUN` line.

<img src="screenshots/run.png" width="720" alt="An update under way: its step, the progress bar and the package being upgraded">

| Prompt | Compact view |
|---|---|
| `[Y/n]`, `[y/N]` | Yes or no, default first |
| `Enter a number (default=N):` | Numbered choices |
| `Enter a selection`, helper menus ending in `==>` | Text box, empty keeps the default |
| sudo prompt | Password |

Another prompt opens the details once its line stands still for a second and ends in `?`, `:` or `>`, and closes them with the answer. pacman's `Proceed with installation?`, `Proceed with download?` and `Do you want to remove these packages?` are confirmed before the run. Conflicts, replacements and keys are always asked.

An update runs the repositories, the AUR, then Flatpak. A failed AUR helper does not stop Flatpak. One that no longer starts, as after a pacman update, fails the AUR until it is rebuilt. Installs and removals share one run, installs first. An install is refused while the package lists are newer than the system, as after an update that broke off. The update page names foreign packages the AUR does not know, as no update reaches them. It shows a Flatpak by the name Flatpak gives it, with its branch where two share that name, by its id where two share both.

Before an AUR build, a page shows every PKGBUILD it runs in full and in colour, each under its base and version: the packages asked for, then the dependencies only the AUR has. An update asks the AUR anew there and builds exactly what it shows. **e** opens a PKGBUILD in the editor, among several after a choice, and **ctrl+s** takes the edit, which the page then marks as a diff. Under them, apart by a rule, the question names the packages, its answers No and Yes as buttons a line below, No chosen. The helper builds without its own review. It fetches the PKGBUILD again, so a change pushed in between goes unseen. An edited one is built with makepkg from the AUR snapshot of its base with the text as edited, after what it needs through the helper as dependencies. Patches and install files of the snapshot are not shown.

**esc**, **q** and **ctrl+c** ask to stop, in the details only **ctrl+c**. Yes sends ctrl+c, repeated as an interrupt after 5 s and as a hang-up after 10 s, never as terminate or kill, which pacman does not catch. A terminal handed over gets the interrupt and the hang-up at once. A run stopped this way ends as Stopped, not as failed. A run that fails after a no to a question that defaults to yes ends as Canceled, unless the script declares its own words for it. Asked again while it stops, the question is whether to leave, and the run ends without the interface. A run that elevates holds off shutdown and sleep, a closed terminal does not stop it. A run left this way ends its work before the program ends. In a terminal handed over, every key goes to the program, **tab** included.

| Offer after a run | When |
|---|---|
| Restart | A new kernel waits |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts, not after a clean-up |
| Update | Updates are pending, not after an update |

A run ends on one page from either view, with its outcome, a failure with its cause. **Output** shows the terminal with its history and every command, without the box, **esc** leads back to the outcome. Back after a success also closes the page the action came from.

<img src="screenshots/done.png" width="720" alt="The end of an update: what may follow, each with its reason">

### Verbose Output

`output: verbose` shows runs in the terminal only, every key but **ctrl+c** goes to the program. bash echoes every command itself, without the box and the `RUN` line. No tool gets a yes flag, every prompt is typed. The password is still asked before the run.

### Password

Asked once per session before the first elevated run and checked with `sudo --validate`. Skipped with `NOPASSWD`. Never sent empty, as pam_faillock counts empty attempts. Kept in memory only, never in a core dump, and never typed into a terminal, where any program of a run could ask for it in sudo's words. Each elevated run hands it to `sudo --stdin --validate` through a pipe, and the program renews sudo's time stamp every minute while the run lasts, so the AUR helper is not asked either. A sudo prompt that comes all the same, as with `timestamp_timeout=0`, is answered by the person.

### Repair

| Entry | Does |
|---|---|
| **Package management** | Removes a database lock no process holds, updates `archlinux-keyring`, then the system |
| **Keyring** | Rebuilds the keyring from the keyring packages, beside the old one, after confirmation. Keys imported by hand are lost |
| **Package files** | `pacman -Qkk` names native packages with missing or altered content, type or link, **Reinstall** reinstalls them after confirmation. Owner, mode and time are ignored, hand-edited configuration stays, AUR packages are only listed |

### Config Updates

Only a file pacdiff lists at that moment is replaced, kept or merged. `/etc/passwd`, `group`, `shadow`, `gshadow` and `sudoers` are merged, never replaced. Replacing a config update, or writing a merge that changed it, first takes a snapper snapshot where snapper manages `/`. **Merge** opens copies in the diff tool as the user, vim on the terminal of the run, and takes what is saved on the left. A merge is written beside the file and renamed over it. A sudoers file must pass `visudo`.

### Services

The filter is always open and keeps the headings System and User above the rows it lets through.

Stopping, restarting or disabling the display manager or the system bus asks first, as the session ends with them. GNOME's own user units refuse a manual stop.

## Clean-Up

**tab** or **⏎** marks a part, `settings.yaml` keeps the choice, **Remove now** removes after confirmation.

| Part | Removes | Default |
|---|---|---|
| `orphans` | Unneeded dependencies, `pacman -Rns` | marked |
| `cache` | Package files beyond 3 versions and of removed packages, `paccache -r`, `paccache -ruk0` | marked |
| `aur` | paru and yay build folders of removed packages | marked |
| `flatpak` | Unused runtimes, `flatpak uninstall --unused` | marked |
| `docker` | Unused images and the build cache, `image prune --all`, `builder prune --all` | unmarked |
| `podman` | Unused images, `image prune --all` | unmarked |

Containers and volumes stay. Docker is read and cleaned up only while it runs. Its sizes need the group `docker`, the clean-up runs as root. Podman is per user. `? MiB` marks a size known only on removal.

## Optional Packages

| Group | Package | Adds |
|---|---|---|
| `packages` | `paru` or `yay` | Builds and updates packages from the AUR |
| `packages` | `reflector` | Ranks the mirrors by speed |
| `packages` | `flatpak` | Updates and cleans up Flatpak apps |
| `packages` | `fwupd` | Updates the firmware of the device |
| `desktop` | `gnome-arch-update` | Shows pending updates in the top bar |
| `desktop` | `libnotify` | Shows desktop notifications about new updates |
| `diff` | `meld`, `kdiff3` | Merges configuration updates side by side |
| `diff` | `vim` | Merges configuration updates in the terminal |

A package counts when its `command` in `scripts/features/features.yaml` works. One that `needs` a fact is offered only where it holds:

| Fact | Holds when | Needed by |
|---|---|---|
| `desktop` | A session in `/usr/share/wayland-sessions` or `/usr/share/xsessions` | flatpak, meld, kdiff3, libnotify, the notification |
| `wayland` | A session in `/usr/share/wayland-sessions` | the menu entry |
| `gnome` | `gnome-shell` installed | gnome-arch-update |

**Settings › Optional packages** installs and removes each, removal with `pacman -Rns`:

| Package | Beyond pacman |
|---|---|
| `paru`, `yay` | Built with makepkg after `git` and `base-devel`, build dependencies removed. **Rebuild** builds one that no longer starts. Removal takes the owner of the command, such as `paru-bin` |
| `reflector` | `/etc/xdg/reflector/reflector.conf` as packaged gets appended: synced within 12 h, 10 latest, by speed, country of the time zone. One changed by hand stays. `reflector.timer` enabled, disabled on removal. **Refresh now** starts `reflector.service`, **Edit list** opens the list in a text editor of its own, **ctrl+s** saves it beside the old one and renames it over, a list without a server is not saved, **esc** asks before discarding changes |
| `fwupd` | `fwupd-refresh.timer` enabled, disabled on removal |
| `gnome-arch-update` | Arch Linux Updates Indicator from extensions.gnome.org, installed by the running GNOME Shell after its own question, active at once. Its commands run this binary. Removed with its settings |

## Settings

`~/.arch-os/settings.yaml`, an absent key is the default:

| Key | Values | Default |
|---|---|---|
| `language` | `en`, `de` | from `LC_ALL`, `LC_MESSAGES`, `LANG` |
| `theme` | a theme id | `nord` |
| `usage` | `true`, `false` | `true` |
| `status` | `all`, `important`, `none` | `all` |
| `aur-helper` | `paru`, `yay`, `none` | paru, else yay |
| `aur-review` | `true`, `false` | `true` |
| `diff-tool` | `meld`, `kdiff3`, `vim` | first installed in this order |
| `output` | `compact`, `verbose` | `compact` |
| `app-menu` | `true`, `false` | `true` |
| `notify` | `hourly`, `daily`, `weekly`, `off` | `hourly` |
| `flatpak` | `true`, `false` | `true` |
| `cleanup` | a part with `true` or `false` | `orphans`, `cache`, `aur`, `flatpak` |
| `hidden-log` | hidden system log messages | none |

- An unparsable file is ignored, named under **Settings › About** and never written. Changes last for the session
- Every start and `init` set up the menu entry and the notification per `app-menu` and `notify`. An installer calls `init` from its chroot as the user
- The timer announces 2 minutes after login, then per `notify`. A notification stays until answered or replaced, and closes once nothing is pending
- `aur-review: true` shows every PKGBUILD before an AUR build and builds on **y**. `false` builds without review
- `status: important` shows only updates, warnings and errors. `true` is read as `all`, `false` as `none`
- `flatpak: false` leaves Flatpak to another app store. `all` is read as `true`, `cleanup` as `false`, `off` as `false` with Flatpak unmarked in the clean-up
- A hidden message ignores numbers, hex values and hashes. While any is hidden, the system log counts the hidden messages below its errors, **⏎** on the count lists them to show again
- The first start and `init` take over the settings of Arch OS Manager 1.x, then remove what it left and the news cache of 2.3 and earlier. `scripts/migrate/migrate.sh` says how to remove this

## Themes

```yaml
name: Nord
colors:
  background: "#2E3440"
  surface: "#3B4252"
  muted: "#616E88"
  text: "#D8DEE9"
  accent: "#88C0D0"
  success: "#A3BE8C"
  warning: "#EBCB8B"
  error: "#BF616A"
```

| Slot | Used for |
|---|---|
| `background` | Everything behind |
| `surface` | Bar and scrollbar tracks, the row under the cursor |
| `muted` | Hints, secondary values, disabled rows |
| `text` | Labels and text |
| `accent` | Cursor, title, progress, pending updates |
| `success`, `warning`, `error` | States |

The built-in themes in [`themes/`](../themes) meet WCAG AA: 4.5 for `text`, 3 for `accent` and the states. A file in `~/.arch-os/themes/` with a built-in id replaces it.

Icons are Nerd Font symbols, in a terminal from `ttf-nerd-fonts-symbols`. The console (`TERM=linux`) gets 16 colours and ASCII.

## Files

| Path | Content |
|---|---|
| `~/.arch-os/settings.yaml` | Settings |
| `~/.arch-os/themes/<id>.yaml` | Own themes |
| `~/.arch-os/state.yaml` | News read, updates announced, the open notification |
| `~/.arch-os/state.lock` | Lock for `state.yaml` |
| `~/.arch-os/logs/system-manager.log` | Runtime and runs, rotated at 2 MiB |
| `~/.arch-os/news.json` | Every news item seen, never deleted, for offline |
| `~/.local/share/applications/system-manager.desktop` | Menu entry |
| `~/.local/share/icons/hicolor/scalable/apps/system-manager.svg` | Icon |
| `~/.local/share/icons/hicolor/symbolic/apps/system-manager-symbolic.svg` | Symbolic icon |
| `~/.config/systemd/user/system-manager-notify.{service,timer}` | Update notification |
| `~/.local/share/gnome-shell/extensions/arch-update@RaphaelRochet/` | Update indicator |

`SM_HOME` moves `~/.arch-os`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` the rest, for a throwaway run.

## How It Works

```
src/                        runtime: interface, parsers, logging, no system command
scripts/<area>/<area>.sh    one system area, operations as functions op_<name>
scripts/<area>/<area>.yaml  what the runtime knows about them
scripts/lib/                lib.sh, sourced by every script, lib.yaml, causes every run may hit
themes/<id>.yaml            built-in themes
locales/de.po               German, English is in the code
assets/fonts/               Fira Code and icons for the window
aur/                        AUR package arch-os-manager
tools/                      AUR release, icon font, splash logo
```

One binary carries everything. Scripts are written per process to `$XDG_RUNTIME_DIR/system-manager-<pid>/`, readable by the user only, removed on exit. The interface thread does no file I/O. Log and state writes have own threads, the end waits up to 10 s for them.

```mermaid
flowchart LR
    R[Runtime] -->|area.sh op args| S[area.sh]
    S -->|stdout| R
    S -->|"fd 3: step, cmd, found, terminal, fail, refused"| R
    S -.->|pseudo terminal| T[Terminal view]

    style R fill:#1793d1,stroke:#1793d1,color:#fff
```

## Scripts

`operation` in `lib.sh` runs `op_<operation>`, a dash in the name an underscore in the function.

| Way | Terminal | Prompts | Limit | Used for |
|---|---|---|---|---|
| Query | none | none | 120 s | Reading state, output the runtime parses |
| Run | own pseudo terminal | answered in the interface | none | Changing the system |

A query may not call `sudo`, the runtime refuses one with `root: true`. It runs at nice 10.

### The yaml

| Key | Meaning |
|---|---|
| `ops` | Each operation by name, with the keys below. build.rs makes it `script::op::<SCRIPT>_<NAME>` |
| `errors` | Exit code from 10: headline, then the next step if any. A test holds them against the `exit` lines |
| `declined` | Exit code: text as for `errors`, where the person said no to a question that defaults to yes |
| `hints` | Output line containing the key: `text` as for `errors`, `offer` the page that fixes it. `lib.yaml` holds pacman's |
| `probe` | `features` only: each optional package under its group, its `command`, what it `adds`, the fact it `needs`. `extension: true` comes from extensions.gnome.org |
| `facts` | `features` only: what a package may need of the system. `fact_<name>` in the script tests it |

| Operation key | Meaning |
|---|---|
| `title` | What it does, as a gerund: run title, start of its failure |
| `confirm` | Asked before the run: question, then the irreversible effect |
| `root` | Calls `sudo`, so the password is asked first. A test holds this against the function |
| `needs` | Optional packages it needs, unavailable until installed |
| `steps` | `step <key>` on fd 3 shows this text during the run |

Every text is English and translated in `locales/de.po`.

### Exit Codes

| Exit | Meaning |
|---|---|
| `0` | Done |
| `1` | Unexpected: the trap of lib.sh writes `fail\t<code>\t<file>\t<line>\t<command>` to fd 3 |
| `2` | No such operation |
| `10` to `99` | Declared in `errors` |

### Environment

| Variable | Value |
|---|---|
| `LC_ALL` | `C.UTF-8`, one known wording |
| `SM_AUR` | AUR helper, empty for none |
| `SM_DIFF` | Diff tool, empty for none |
| `SM_FLATPAK` | `on` where Flatpak is installed and enabled, else `off` |
| `SM_MIRRORLIST` | The mirror list, `/etc/pacman.d/mirrorlist` unless set, for tests |
| `SM_PASSWORD` | `on` where a run that elevates gets the password on fd 4 and fd 5, else unset |
| `SM_PROGRAM` | This program, which renews sudo's time stamp for the run |
| `SM_RUN` | Title of a run that elevates, else unset |
| `SM_TERMINAL` | `on` with verbose output, `off` in other runs, unset in a query |
| `SUDO_PROMPT` | Fixed prompt the runtime recognises |
| `TERM` | `xterm-256color` in a run |

`lib.sh` sets `set -Eeuo pipefail`, `inherit_errexit` and `nullglob` and ignores a hangup. A run that elevates holds off shutdown and sleep through logind and its `run_lock`. A run names each program on the `PATH` before it starts, through xtrace on fd 6: as `cmd\t<command>` on fd 3, with verbose output on the terminal.

| Function | Does |
|---|---|
| `operation` | Runs `op_<name>`, last line of every script. Leading `--pkgbuild <base> <text>` give edited PKGBUILDs |
| `step` | Names the phase of a run |
| `found` | Names what a run found, for the action after it |
| `behind` | Whether the package lists are newer than the system |
| `allow` | Accepts the exit codes named, as `grep` ends with 1 on nothing |
| `scratch` | Own folder as `$work`, removed at the end |
| `fetch` | curl bound to https, redirects too, with time limits |
| `aur` | Helper of `$SM_AUR` |
| `aur_sync` | Edited PKGBUILDs built first, then the helper without its own review and without their packages, its menus on the terminal in verbose output |
| `asks` | Whether tools prompt in verbose output, else each tool gets its yes flag |
| `run_lock` | Lock a run holds, for its queries to wait on |
| `on_bus` | Runs a command on the session bus, else on a private one |
| `arch_update_dir` | Folder of the update indicator, the user's before the system's |

A function more than one script needs goes into `lib.sh`.

### A New Operation

1. `op_<name>` in `scripts/<area>/<area>.sh`. A new area is a folder whose script sources `lib.sh` in its first two lines and ends with `operation "$@"`
2. Its entry under `ops` in `scripts/<area>/<area>.yaml`, at least `title`
3. Its texts in `locales/de.po`

`make check` fails until all three agree.

## Building

| Target | Does |
|---|---|
| `make check` | gitleaks, format, clippy, shellcheck, yamllint, actionlint, zizmor, msgfmt, tests, `aur-check`, release build |
| `make fmt` | cargo fmt and shfmt |
| `make run` | Interface against a throwaway `target/home` |
| `make aur-check` | `aur/PKGBUILD` stamped with stand-ins, read by makepkg |
| `make screenshots` | `docs/screenshots/` from example data, without the version |
| `make banner` | `docs/banner.png` from two screenshots, by banner.py of murkl/workflows, with chromium, imagemagick and FiraCode Nerd Font |
| `tools/aur.sh` | AUR package: stamp, build, push, binary on the release, key |
| `tools/icons.sh` | Icon font cut to what `src/ui/icon.rs` names |
| `tools/logo.sh` | Larger splash logo steps, rastered from the Arch Linux SVG |

Tests run on Arch, as in CI: scripts against stand-ins for pacman, sudo and others, read-only ones against the real pacman.

build.rs names a pre-release of the next patch, such as `1.9.2-dev`, unless `SM_VERSION` names the release.

**[➜ Contributing](CONTRIBUTING.md#workflow)**
