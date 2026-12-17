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
| `ctrl+shift+v` | Pastes in the window, also `shift+insert` |
| `q` | Quits |
| `ctrl+c` | Quits, in a run stops it |

In the details of a run, every key but `ctrl+c` goes to the program.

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

<p align="center"><img src="screenshots/run.png" width="100%" alt="An update under way: its step, the progress bar and the package being upgraded"><br><sub><b>Run</b> · step and progress</sub></p>

| Prompt | Answered as |
|---|---|
| `[Y/n]`, `[y/N]` | Yes or no, default first |
| Numbered choices | Choice |
| Text input of a helper | Text box, empty keeps the default |
| sudo | Password |

Any other prompt opens the details. `output: verbose` shows runs in the terminal only, every prompt typed. pacman's own confirmation is asked before the run, conflicts, replacements and keys always. A run that elevates holds off shutdown and sleep. A closed terminal does not stop it, a question only the person can answer then does.

## After a Run

A run ends with its outcome and what may follow, each with its reason.

<p align="center"><img src="screenshots/done.png" width="100%" alt="The end of an update: what may follow, each with its reason"><br><sub><b>Done</b> · outcome and next steps</sub></p>

| Offer | When |
|---|---|
| Restart | A new kernel waits |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts |
| Update | Updates are pending |

## Password

Asked once per session before the first elevated run and checked with `sudo --validate`. It stays in memory and reaches `sudo --stdin` through a pipe.

| Case | Behaviour |
|---|---|
| `NOPASSWD` | Not asked |
| AUR helper | Not asked, sudo's time stamp is renewed during the run |

## Update

Without AUR screening, an update runs the repositories, the AUR, then Flatpak.

| Case | Behaviour |
|---|---|
| Install | Refused while the package lists are newer than the system |
| Foreign package | Named when the AUR does not know it |
| AUR build | Every file of the package shown first, `e` edits the PKGBUILD |
| After the review | Built at the commit shown, a package not shown is refused |
| Other build running | AUR left out while makepkg runs |

### AUR update screening

Open **Settings › AUR update screening** and turn on **Screen pending AUR updates**. All six public sources are selected initially. You can switch each source on or off and choose how the manager handles minor findings, suspicious findings, and missing scans. Screening is off by default.

| Update group | Default action |
|---|---|
| Green · No findings | You can update the group or an individual package. |
| Gray · Minor findings | Inspect the reports before approving the update. |
| Yellow · Suspicious findings | The manager blocks the update. |
| Orange · Missing scan | The manager defers the update until a clean scan arrives. |
| Red · Confirmed malicious | The manager blocks the update. This policy is fixed. |

<img src="screenshots/aur-screening.png" width="720" alt="The Update page groups example AUR packages by severity and offers separate actions for official updates, clean AUR updates and inspection.">

**Inspect AUR findings** shows reports that identify the complete pending version, including the epoch and package release when present. Each report shows its source, native verdict, and findings. Click its link to open it in your default browser, or select it with **Tab** and press **Enter**. When no source identifies the pending version, the package appears under **Deferred: Missing scan** with the default policy.

For services that index recipes by package base, the manager uses the AUR’s version-matched base name for split packages. Official updates remain available while scans run. A service that times out or returns an older or unversioned assessment contributes no report for that candidate.

| Source | Evidence displayed |
|---|---|
| [WTAKO AUR Audit](https://wtako.net/services/aur-audit/docs) | The API returns the assessed version and individual flags. Yellow flags indicate minor findings, red flags indicate suspicious findings, and black flags identify confirmed malicious findings. |
| [AURWatch](https://aurwatch.org/) | Its current lookup omits the assessed version, so these results cannot qualify for a pending update. |
| [pkglint AUR Report Card](https://jamison.lahman.dev/pkglint/index.html) | The report supplies the assessed version, packaging hygiene grade, and lint findings. Errors and critical lint findings warrant inspection as suspicious. |
| [AUR AI Reviewer](https://aur-review.com/) | Version-specific reviews score individual changes from 0 to 5. Scores 1–2 map to minor and 3–5 to suspicious. |
| [AUR Sleuth](https://mgalgs.io/aur-sleuth/) | The manager reads the audits for the pending version. A provider-confirmed verdict blocks the release when its audits and the judge’s decision identify that same version. |
| [Cretezy AUR Security](https://aur-security.cretezy.com/) | Commit-specific reports include the version, verdict, and available explanation. Suspicious and dangerous verdicts map to suspicious. |

The manager shows **No findings** when at least one enabled source has a clean assessment for the candidate version and no matching assessment raises a concern. The most severe matching finding determines the category. A confirmed malicious finding blocks that release even when its source later becomes unavailable or is disabled.

**Inspect** lets you approve the specific version and evidence you reviewed. If a provider temporarily returns only the summary of an approved finding, the update stays out of installation until the full assessment matches again. A changed finding requires a new approval. **Defer** keeps a package out of installation until a matching clean scan arrives or you change the policy that deferred it. **Block** disables approval while that category applies. You can also defer an individual update during inspection or cancel that deferral later. A confirmed block for the pending release can be cleared by a matching clean report from the source that raised it. A different release is assessed on its own results. When screening is off and there are remembered blocks, the manager pins any selected AUR updates to the displayed versions.

Install pending official updates first. You can install one eligible package from its report, either eligible group on its own, or both groups together. The manager checks the reports and local decisions again, clones each selected recipe into a temporary directory, and verifies its name and version there. Yay or Paru builds those same directories with `-Bi`. Each run uses a private workspace under `$XDG_CACHE_HOME` (or `~/.cache`) and cleans it up on exit. The checkout stays at the verified commit during the run. A recipe that computes its version with `pkgver()` can still produce a different version from a moving source.

A local build can install every output of a split recipe. The manager therefore requires the selection to include every output listed in that recipe. When the selection leaves out a pending update, build prerequisites must be available from installed packages, selected updates, or the configured sync repositories. The manager checks version constraints and virtual provisions for the selected split packages and architecture.

Screening applies to pending updates on the Update page. New packages, newly introduced dependencies, helper rebuilds, and transactions started outside this page have their usual package-manager behavior. With **AUR review** or verbose output enabled, the manager shows the checked-out recipes and asks for confirmation before passing them to the helper. The makepkg wrapper builds only the bases and commits in that review.

## Config Updates

**Merge** opens the diff tool and takes what is saved on the left.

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
| `aur-screening` | `true`, `false` | `false` |
| `aur-screening-sources` | Map of source IDs to `true` or `false`: `wtako`, `aurwatch`, `pkglint`, `aur-review`, `aur-sleuth`, `cretezy` | All sources enabled when screening is on |
| `aur-screening-policies` | Map of `minor`, `suspicious`, and `missing` to `inspect`, `defer`, or `block` | `minor: inspect`, `suspicious: block`, `missing: defer` |
| `diff-tool` | `meld`, `kdiff3`, `vim` | first installed |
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
