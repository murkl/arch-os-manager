# Reference

## Command Line

Runs as the user and asks for the sudo password itself. As root only `check` works.

| Command | Does |
|---|---|
| `system-manager` | Interface in the terminal, else in a window |
| `system-manager --window` | Interface in a window |
| `system-manager <page>` | Opens `upgrade`, `news`, `packages`, `services`, `log`, `cleanup`, `pacnew`, `mirrors`, `firmware`, `repair`, `settings` or `features` |
| `system-manager init` | Sets up the menu entry, the update notification and the update indicator |
| `system-manager check` | Prints pending updates like checkupdates, AUR as `aur/name`, Flatpak as `flatpak/id` |
| `system-manager notify` | Announces pending updates, with `--new` only unannounced ones |

`check` exits 2 without updates and 1 if a source failed. `check` and `notify` wait up to an hour for a running update.

## Keys

Each page names its keys in the footer. Held keys repeat only to move or type.

### Everywhere

| Key | Does |
|---|---|
| **↑↓**, **j k** | Choose |
| **⇞⇟**, wheel | Scroll |
| **⏎**, **l**, **→** | What the footer names |
| **esc**, **backspace**, **h**, **←** | Back |
| **f**, **/** | Filter, in the main menu across everything |
| **g G**, **home end** | First, last |
| **q** | Quit |
| **ctrl+c** | Quit, in a run ask to stop |

### On a Page

| Key | Does |
|---|---|
| **tab** | Run: details or compact view. Packages, clean-up: mark. News: read or unread |
| **← →**, **h l** | Yes or no question: choose |
| **e** | AUR review: edit a PKGBUILD |
| **ctrl+s** | Editor: save |
| **x** | System log: hide a message |
| **r** | Main menu: reload |

### In a Text Box

| Key | Does |
|---|---|
| **← →**, **home end** | Move the cursor |
| **ctrl+← →** | Move by word |
| **backspace**, **delete** | Delete left, right |
| **ctrl+backspace**, **ctrl+w** | Delete the word left |
| **ctrl+u** | Delete to the start |
| **esc** | Close |

In the details of a run, every key but **ctrl+c** goes to the program.

## Main Menu

The top row shows the usage in percent, read every 2 s.

| Block | In use |
|---|---|
| CPU | Busy time of the last 2 s |
| RAM | Total minus available |
| Disk | `/` as `df` counts it |

Below 75 % it shows as success, below 90 % as warning, else as error.

## Runs

A run shows its step and pacman's progress, **tab** the running command and its terminal.

<p align="center"><img src="screenshots/run.png" width="100%" alt="An update under way: its step, the progress bar and the package being upgraded"><br><sub><b>Run</b> · step and progress</sub></p>

| Prompt | Answered as |
|---|---|
| `[Y/n]`, `[y/N]` | Yes or no, default first |
| Numbered choices | Choice |
| Text input of a helper | Text box, empty keeps the default |
| sudo | Password |

Any other prompt opens the details. `output: verbose` shows runs in the terminal only, every prompt typed. pacman's own confirmation is asked before the run, conflicts, replacements and keys always. A run that elevates holds off shutdown and sleep, a closed terminal does not stop it.

| Offer after a run | When |
|---|---|
| Restart | A new kernel waits |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts |
| Update | Updates are pending |

<p align="center"><img src="screenshots/done.png" width="100%" alt="The end of an update: what may follow, each with its reason"><br><sub><b>Done</b> · outcome and next steps</sub></p>

## Password

Asked once per session before the first elevated run and checked with `sudo --validate`.

| Case | Behaviour |
|---|---|
| `NOPASSWD` | Not asked |
| Storage | Memory only, never typed into a terminal |
| Handover | Through a pipe to `sudo --stdin` |
| AUR helper | Not asked, sudo's time stamp is renewed during the run |

## Update

An update runs the repositories, the AUR, then Flatpak.

| Case | Behaviour |
|---|---|
| Install | Refused while the package lists are newer than the system |
| Foreign package | Named when the AUR does not know it |
| AUR build | Every PKGBUILD shown first, **e** edits one |
| Edited PKGBUILD | Built with makepkg from the AUR snapshot |

Patches and install files of a snapshot are not shown.

## Config Updates

**Merge** opens the diff tool and takes what is saved on the left.

| File | Behaviour |
|---|---|
| `passwd`, `group`, `shadow`, `gshadow`, `sudoers` | Merged, never replaced |
| `sudoers` | Must pass `visudo` |
| Any, with snapper on `/` | Snapshot first |

## Services

Stopping, restarting or disabling the display manager or the system bus asks first, as the session ends with them.

## Repair

An entry that cannot be undone asks first.

| Entry | Does |
|---|---|
| **Package management** | Removes a stale database lock, updates `archlinux-keyring`, then the system |
| **Keyring** | Recreates the keyring from the keyring packages. Keys imported by hand are lost |
| **Package files** | Checks every package for missing or altered files, **Reinstall** reinstalls them. Configuration stays, AUR packages are only listed |

## Clean-Up

**tab** marks a part, `settings.yaml` keeps the choice, **Remove now** removes the marked parts.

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
| `diff-tool` | `meld`, `kdiff3`, `vim` | first installed |
| `output` | `compact`, `verbose` | `compact` |
| `app-menu` | `true`, `false` | `true` |
| `notify` | `hourly`, `daily`, `weekly`, `off` | `hourly` |
| `flatpak` | `true`, `false` | `true` |
| `cleanup` | a part with `true` or `false` | `orphans`, `cache`, `aur`, `flatpak` |
| `hidden-log` | hidden system log messages | none |

An unparsable file is ignored and named under **Settings › About**. Every start and `init` set up the menu entry and the notification. The first start takes over the settings of Arch OS Manager 1.x.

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

The built-in themes in [`themes/`](../themes) meet WCAG AA. Icons need `ttf-nerd-fonts-symbols` in a terminal, the Linux console gets 16 colours and ASCII.

## Files

`SM_HOME` moves `~/.arch-os`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` the rest.

| Path | Content |
|---|---|
| `~/.arch-os/settings.yaml` | Settings |
| `~/.arch-os/themes/<id>.yaml` | Own themes |
| `~/.arch-os/state.yaml` | News read, updates announced |
| `~/.arch-os/logs/system-manager.log` | Log, rotated at 2 MiB |
| `~/.arch-os/news.json` | News seen, for offline |
| `~/.local/share/applications/system-manager.desktop` | Menu entry |
| `~/.config/systemd/user/system-manager-notify.{service,timer}` | Update notification |
