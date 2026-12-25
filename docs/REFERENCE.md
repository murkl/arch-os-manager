# Reference

## Command Line

Runs as the user and asks for the sudo password itself. As root only `check` works.

| Command | Does |
|---|---|
| `system-manager` | Opens the interface in the terminal, else in a window |
| `system-manager --window` | Opens the interface in a window, also `-w` |
| `system-manager <page>` | Opens `upgrade`, `news`, `packages`, `services`, `log`, `cleanup`, `pacnew`, `mirrors`, `firmware`, `repair`, `settings` or `features` |
| `system-manager init` | Sets up the menu entry, the update notification and the update indicator |
| `system-manager check` | Prints pending updates like checkupdates, AUR as `aur/name`, Flatpak as `flatpak/id` |
| `system-manager notify` | Notifies about pending updates, with `--new` only about new ones |
| `system-manager report` | Writes a bug report from the end of the log |
| `system-manager --help` | Lists the commands, also `-h` |
| `system-manager --version` | Prints the version, also `-V` |

`check` exits 2 without updates, 1 if none shows and a source failed. `check` and `notify` wait up to an hour for a running update.

## Keys

Each page names its keys in the footer.

| Key | Does |
|---|---|
| `↑` `↓` | Chooses, also `j` `k` |
| `⏎` | Opens, also `l` |
| `esc` | Goes back, also `backspace` `h` |
| `f` | Filters, searches in the main menu |
| `tab` | Marks, marks as read, shows the details of a run |
| `e` | Edits a PKGBUILD |
| `x` | Hides a log message |
| `r` | Reloads the main menu |
| `ctrl+shift+c` | Copies the marked text in the window, also `ctrl+insert` |
| `ctrl+shift+v` | Pastes in the window, also `shift+insert` |
| `q` | Quits |
| `ctrl+c` | Quits, in a run stops it |

In the details of a run, every key but `ctrl+c` goes to the program.

The mouse marks text. In a terminal, copy with the terminal's own shortcut, and hold `shift` to mark in the details of a live run.

## Main Menu

The top row shows the usage in percent, read every 2 s.

| Block | In use |
|---|---|
| CPU | Busy time of the last 2 s |
| RAM | Total minus available |
| Disk | `/` as `df` counts it |

Below 75 % it shows as success, below 90 % as warning, else as error.

## Runs

A run shows its step and pacman's progress, `tab` the running command and its terminal.

<p align="center"><img src="assets/run.png" width="100%" alt="An update under way: its step, the progress bar and the package being upgraded"><br><sub><b>Run</b> · step and progress</sub></p>

| Prompt | Answered as |
|---|---|
| `[Y/n]`, `[y/N]` | Yes or no, default first |
| Numbered choices | Choice |
| Text input of a helper | Text box, empty keeps the default |
| sudo | Password |

Any other prompt opens the details. `output: verbose` shows runs in the terminal only, every prompt typed. pacman's own confirmation is asked before the run, conflicts, replacements and keys always. A run that elevates holds off shutdown and sleep, except over SSH. A closed terminal does not stop it, a question only the person can answer then does.

## After a Run

A run ends with its outcome and what may follow, each with its reason.

<p align="center"><img src="assets/done.png" width="100%" alt="The end of an update: what may follow, each with its reason"><br><sub><b>Done</b> · outcome and next steps</sub></p>

| Offer | When |
|---|---|
| Restart | A new kernel waits |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts |
| Update | Updates are pending |

## Password

Asked once per session before the first elevated run and checked with `sudo --validate`. It stays in memory and reaches `sudo --stdin` through a socket.

| Case | Behaviour |
|---|---|
| `NOPASSWD` | Not asked |
| Wrong password | Asked again, one failed attempt for `pam_faillock` |
| Account locked by `pam_faillock` | Run refused |
| AUR helper | Not asked, sudo's time stamp is renewed during the run |

## Update

An update runs the repositories, the AUR, then Flatpak.

| Case | Behaviour |
|---|---|
| Install | Refused while the package lists are newer than the system |
| Foreign package | Named when the AUR does not know it |
| AUR build | Every file of the package shown first, `e` edits the PKGBUILD |
| Invisible, combining or private-use character, one Fira Code lacks, a Greek or Cyrillic letter in a Latin word or one like `;`, `:`, `-`, `/`, `K`, `` ` `` or `\` | Shown as its code point, such as `<U+200B>` |
| Tab, blank at the end of a line | Shown as `→`, `·` |
| Line wider than the review page | Continues below after `↪` |
| Script not a UTF-8 text file, or a link | Build refused for a PKGBUILD, `.install` or `.sh` file |
| Update with a refused package | Left out with the packages that need it |
| None of the packages in the AUR | Build refused |
| After the review | Built at the commit shown, a package not shown is refused |
| AUR package not readable | Repositories and Flatpak can still be updated |
| Other build running | AUR left out while makepkg runs |
| Other update running | Refused until it finishes |

## Config Updates

**Merge** opens the diff tool and takes what is saved on the left. `DIFFTOOL` names another program for it and goes before the setting, such as `DIFFTOOL=dplex system-manager pacnew`. A program not found is ignored. The value is a name or a path without arguments, a script holds those. The program gets the current and the new file, saves into the first and ends with 0. `meld`, `kdiff3` and `vim` keep their own arguments.

| File | Behaviour |
|---|---|
| `passwd`, `group`, `shadow`, `gshadow`, `sudoers` | Merged, never replaced |
| `sudoers` | Must pass `visudo` |
| Any, with snapper on `/` | Snapshot first |

## Services

Asks before it stops, restarts or disables the display manager or the system bus, as the session ends with them.

## Repair

An entry that cannot be undone asks first.

| Entry | Does |
|---|---|
| **Package management** | Removes a stale database lock, updates `archlinux-keyring`, then the system |
| **Keyring** | Recreates the keyring from the keyring packages. Keys imported by hand are lost |
| **Package files** | Checks every package for missing or altered files, **Reinstall** reinstalls them. Configuration stays, AUR packages are only listed |

## Clean-Up

`tab` marks a part, `settings.yaml` keeps the choice, **Remove now** removes the marked parts.

| Part | Removes | Default |
|---|---|---|
| `orphans` | Unneeded dependencies | marked |
| `cache` | Package files beyond 3 versions and of removed packages | marked |
| `aur` | paru and yay build folders of removed packages | marked |
| `flatpak` | Unused runtimes | marked |
| `docker` | Unused images and the build cache, while Docker runs | unmarked |
| `podman` | Unused images of the user | unmarked |

Containers and volumes stay. `? MiB` marks a size known only on removal.

## Optional Packages

**Settings › Optional packages** installs and removes them, each only where the system fits.

| Package | Adds |
|---|---|
| `paru`, `yay` | Builds and updates packages from the AUR |
| `reflector` | Ranks the mirrors by speed, country of the time zone |
| `flatpak` | Updates and cleans up Flatpak apps |
| `fwupd` | Updates the firmware |
| `gnome-arch-update` | Shows pending updates in the top bar |
| `libnotify` | Shows desktop notifications about new updates |
| `meld`, `kdiff3`, `vim` | Merges configuration updates |

## Settings

`~/.arch-os/settings.yaml` holds what was chosen, an absent key is the default.

| Key | Values | Default |
|---|---|---|
| `language` | `en`, `de` | from `LC_ALL`, `LC_MESSAGES`, `LANG` |
| `theme` | a theme id | `nord` |
| `usage` | `true`, `false` | `true` |
| `status` | `all`, `important`, `none` | `all` |
| `aur-helper` | `paru`, `yay`, `none` | paru, else yay |
| `aur-review` | `true`, `false` | `true` |
| `diff-tool` | `meld`, `kdiff3`, `vim` | first that works |
| `output` | `compact`, `verbose` | `compact` |
| `app-menu` | `true`, `false` | `true` |
| `notify` | `hourly`, `daily`, `weekly`, `off` | `hourly` |
| `flatpak` | `true`, `false` | `true` |
| `cleanup` | a part with `true` or `false` | `orphans`, `cache`, `aur`, `flatpak` |
| `hidden-log` | hidden system log messages | none |

An unparsable file is ignored and named under **Settings › About**. Every start and `init` set up the menu entry and the notification.

## Themes

A file in `~/.arch-os/themes/` with a built-in id replaces it.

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

The built-in themes in [`src/assets/themes/`](../src/assets/themes) meet WCAG AA. Icons need `ttf-nerd-fonts-symbols` in a terminal, the Linux console gets 16 colours and ASCII.

## Files

`SM_HOME` moves `~/.arch-os`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` the rest.

| Path | Content |
|---|---|
| `~/.arch-os/settings.yaml` | Settings |
| `~/.arch-os/themes/<id>.yaml` | Own themes |
| `~/.arch-os/state.yaml` | News read, updates announced |
| `~/.arch-os/logs/system-manager.log` | Log, rotated at 2 MiB to `system-manager.log.1` |
| `~/.arch-os/logs/report.txt` | Last bug report |
| `~/.arch-os/news.json` | News seen, for offline |
| `~/.local/share/applications/system-manager.desktop` | Menu entry |
| `~/.config/systemd/user/system-manager-notify.{service,timer}` | Update notification |

## Report a Bug

Write a report right after the failure:

```sh
system-manager report
```

Attach `~/.arch-os/logs/report.txt` to a **[new issue](https://github.com/murkl/arch-os-manager/issues/new/choose)**.

**Note:** _The report holds the kernel, desktop, language, settings, package names and the output of the last runs. The home shows as `~`, passwords are excluded. Issues are public, so read it before attaching it._
