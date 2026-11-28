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

Each page names its keys in the footer.

| Key | Does |
|---|---|
| **esc**, **backspace**, **h** | Back |
| **q** | Quit |
| **ctrl+c** | Quit, in a run ask to stop |
| **f**, **/** | Filter, in the main menu across everything |
| **j k**, **l** | Choose, open |
| **g**, **G** | First, last |

In a text box, letters are typed, **esc** closes it, and **ctrl+←→**, **ctrl+w** and **ctrl+u** move and delete by word or to the start.

## Main Menu

The top row shows CPU, RAM and disk usage of `/` in percent, read every 2 s. `usage: false` hides it.

## Packages

The search asks the repositories and, from 3 letters with paru or yay, the AUR, each listed as it answers.

## Runs

A run shows its step and pacman's progress. **tab** switches to the details: the running command and the terminal, where every key goes to the program. The log names each command as a `RUN` line.

<img src="screenshots/run.png" width="720" alt="An update under way: its step, the progress bar and the package being upgraded">

Yes or no, numbered choices, text input and the sudo prompt are answered in the compact view. Any other prompt opens the details. pacman's own confirmation is asked before the run, conflicts, replacements and keys always.

An update runs the repositories, the AUR, then Flatpak. Installs and removals share one run. An install is refused while the package lists are newer than the system. The update page names foreign packages the AUR does not know.

Before an AUR build, a page shows every PKGBUILD it runs, the packages asked for, then the dependencies only the AUR has. **e** edits one, **ctrl+s** takes the edit, built with makepkg from the AUR snapshot. Patches and install files are not shown.

**esc**, **q** and **ctrl+c** ask to stop, in the details only **ctrl+c**. Yes sends an interrupt, never a kill, which pacman does not catch. A run that elevates holds off shutdown and sleep, a closed terminal does not stop it.

| Offer after a run | When |
|---|---|
| Restart | A new kernel waits |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts |
| Update | Updates are pending |

**Output** shows the terminal with every command.

<img src="screenshots/done.png" width="720" alt="The end of an update: what may follow, each with its reason">

`output: verbose` shows runs in the terminal only. No tool gets a yes flag, every prompt is typed.

### Password

Asked once per session before the first elevated run and checked with `sudo --validate`. Skipped with `NOPASSWD`. Kept in memory only and handed to sudo through a pipe, never typed into a terminal. sudo's time stamp is renewed while a run lasts, so the AUR helper is not asked either.

### Repair

| Entry | Does |
|---|---|
| **Package management** | Removes a stale database lock, updates `archlinux-keyring`, then the system |
| **Keyring** | Rebuilds the keyring from the keyring packages. Keys imported by hand are lost |
| **Package files** | Reinstalls native packages whose files `pacman -Qkk` finds missing or altered. Configuration stays, AUR packages are only listed |

### Config Updates

**Merge** opens the diff tool and takes what is saved on the left. `/etc/passwd`, `group`, `shadow`, `gshadow` and `sudoers` are merged, never replaced, a sudoers file must pass `visudo`. A snapper snapshot comes first where snapper manages `/`.

### Services

Stopping, restarting or disabling the display manager or the system bus asks first, as the session ends with them.

## Clean-Up

**tab** marks a part, `settings.yaml` keeps the choice, **Remove now** removes after confirmation.

| Part | Removes | Default |
|---|---|---|
| `orphans` | Unneeded dependencies, `pacman -Rns` | marked |
| `cache` | Package files beyond 3 versions and of removed packages, `paccache` | marked |
| `aur` | paru and yay build folders of removed packages | marked |
| `flatpak` | Unused runtimes | marked |
| `docker` | Unused images and the build cache, while Docker runs | unmarked |
| `podman` | Unused images of the user | unmarked |

Containers and volumes stay. `? MiB` marks a size known only on removal.

## Optional Packages

**Settings › Optional packages** installs and removes them. Each is offered only where the system fits, such as GNOME for `gnome-arch-update`.

| Package | Adds |
|---|---|
| `paru`, `yay` | Builds and updates packages from the AUR |
| `reflector` | Ranks the mirrors by speed, synced within 12 h, country of the time zone, `reflector.timer` |
| `flatpak` | Updates and cleans up Flatpak apps |
| `fwupd` | Updates the firmware, `fwupd-refresh.timer` |
| `gnome-arch-update` | Shows pending updates in the top bar |
| `libnotify` | Shows desktop notifications about new updates |
| `meld`, `kdiff3`, `vim` | Merges configuration updates |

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

- An unparsable file is ignored, named under **Settings › About** and never written
- Every start and `init` set up the menu entry and the notification per `app-menu` and `notify`
- The first start and `init` take over the settings of Arch OS Manager 1.x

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

The built-in themes in [`themes/`](../themes) meet WCAG AA. A file in `~/.arch-os/themes/` with a built-in id replaces it. Icons need `ttf-nerd-fonts-symbols` in a terminal. The Linux console gets 16 colours and ASCII.

## Files

| Path | Content |
|---|---|
| `~/.arch-os/settings.yaml` | Settings |
| `~/.arch-os/themes/<id>.yaml` | Own themes |
| `~/.arch-os/state.yaml` | News read, updates announced |
| `~/.arch-os/logs/system-manager.log` | Log, rotated at 2 MiB |
| `~/.arch-os/news.json` | News seen, for offline |
| `~/.local/share/applications/system-manager.desktop` | Menu entry |
| `~/.config/systemd/user/system-manager-notify.{service,timer}` | Update notification |

`SM_HOME` moves `~/.arch-os`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` the rest.
