# Reference

## Command Line

Runs as the user and asks for the sudo password itself. As root only `check` works.

| Command | Does |
|---|---|
| `system-manager` | Opens the interface in the terminal, else in a window |
| `system-manager --window` | Opens the interface in a window, also `-w` |
| `system-manager <page>` | Opens `upgrade`, `finish`, `news`, `packages`, `services`, `log`, `cleanup`, `pacnew`, `mirrors`, `firmware`, `repair`, `settings` or `features` |
| `system-manager init` | Sets up the update notification and the update indicator |
| `system-manager check` | Prints pending updates like checkupdates, AUR as `aur/name`, Flatpak as `flatpak/id` |
| `system-manager notify` | Notifies about pending updates, with `--new` only about new ones |
| `system-manager connector` | Serves other programs on the session bus, which starts it by itself |
| `system-manager report` | Writes a bug report from the end of the log |
| `system-manager --help` | Lists the pages and commands, also `-h` |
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

The mouse marks text, in the window it also drags the scrollbar. In a terminal, copy with the terminal's own shortcut, and hold `shift` to mark in the details of a live run.

## Window

A session has one window. A second start calls for attention in the open one and ends, on GNOME with a notification that brings it to the front.

| Case | Behaviour |
|---|---|
| Start with a page | The open window goes to it, but not during a run, a question, a review or text input |
| Closed during a run | The run goes on, the next start opens a new window |
| Closed at an open question of a run | Asks whether to stop the run |
| No answer within 3 s | A second window opens, the first has the session again once that is closed |
| No session bus, or `SM_HOME` set | Every start has a window of its own |
| Text size of the desktop changed, such as **Large Text** in GNOME | Text follows at once, unless **Settings › Text size** names another |
| Light or dark of the desktop changed | Colours follow at once, unless **Settings › Mode** names one |
| Accent of the desktop changed | Follows at once in the theme **Default** |

Packages another program changed are read anew within a few seconds.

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

Any other prompt opens the details. `output: verbose` shows runs in the terminal only, every prompt typed, the upgrade menu of an AUR helper included. pacman's own confirmation is asked before the run, conflicts, replacements and keys always. Build dependencies an AUR helper would ask about stay, **Clean up** offers them.

| Case | Behaviour |
|---|---|
| Shutdown, sleep or logout during a run with sudo | Held off, except over SSH. The desktop may offer to log out anyway |
| Stop while packages are installed or removed | Asks with a warning, as the system may not start afterwards |
| Lid closed | Suspends as `LidSwitchIgnoreInhibited` of logind says, by default also during a run |
| Window or terminal closed | The run goes on, a later question only the person can answer stops it, within a minute at most |
| Question while the window has no focus | Notification until the answer, needs `libnotify` |
| Failure or stop after the window or terminal closed | Notification with the cause, needs `libnotify` |
| Update in another System Manager | Shown as `running` in the main menu, the update page offers none, everything is read anew after it |

## After a Run

A run ends with its outcome and what may follow, each with its reason.

<p align="center"><img src="assets/done.png" width="100%" alt="The end of an update: what may follow, each with its reason"><br><sub><b>Done</b> · outcome and next steps</sub></p>

| Offer | When |
|---|---|
| Finish update | An update was interrupted, by the log and the database of pacman. After its last package, only a missing default image of mkinitcpio counts. Runs **[➜ Package management](#repair)** |
| Restart | A new kernel waits, unless an update is unfinished |
| Config updates | `.pacnew` or `.pacsave` files are open |
| Services | A service failed |
| Clean up | Marked unneeded packages or 1 GiB in marked parts |
| Update | Updates are pending, not after an older version, which it would replace |

## Password

sudo asks once per run, before anything begins. The password goes straight to `sudo --stdin` through a socket and is not kept.

| Case | Behaviour |
|---|---|
| `NOPASSWD` | Not asked, unless another rule of the user needs the password, as `verifypw` of sudoers says |
| Wrong password | sudo asks again up to its limit, three by default, then the run fails |
| Account locked by `pam_faillock` | Refused like a wrong password, sudo names the lock only with `!pam_silent` in sudoers |
| No password within 5 minutes, `passwd_timeout` in sudoers | The run fails, one failed attempt for `pam_faillock` |
| `esc` at the question | Nothing begins, no failed attempt |
| Long run, AUR helper | Not asked again, sudo's time stamp is renewed until the run ends |
| Time stamp over all the same, such as after sleep | sudo asks once more, the run goes on |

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
| Update started by another program through the connector | Shown in its place, also once the connector is off, with progress, questions and output, `esc` leaves it running, `ctrl+c` stops it. It shows as interrupted where the connector ends unexpectedly |
| AUR review off | Built without showing the files, also in an update another program starts |
| After the review | Built at the commit shown, a package not shown is refused |
| AUR package not readable | Repositories and Flatpak can still be updated |
| Other build running | AUR left out while makepkg runs |
| Other update running | Refused until it finishes |

## Config Updates

**Merge** opens the diff tool and takes what is saved on the left. `DIFFPROG` names another program for it as for pacdiff and goes before the setting, such as `DIFFPROG='vim -d' system-manager pacnew`. A program not found is ignored. It gets the new and the current file after its own arguments, saves into the current one and ends with 0.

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
| **Package management** | Removes a stale database lock, updates `archlinux-keyring`, then the system, with all packages of an interrupted update again. Those not in the repositories are only listed |
| **Keyring** | Recreates the keyring from the keyring packages. Keys imported by hand are lost |
| **Package files** | Checks every package for missing or altered files, **Reinstall** reinstalls them. Configuration stays, AUR packages are only listed |

## Clean-Up

`tab` marks a part, `settings.yaml` keeps the choice, **Remove now** removes the marked parts.

| Part | Removes | Default |
|---|---|---|
| `orphans` | Dependencies no package needs any more, with what only they need | marked |
| `cache` | Package files beyond 3 versions and of removed packages | marked |
| `aur` | paru and yay build folders of removed packages | marked |
| `flatpak` | Unused runtimes | marked |
| `docker` | Unused images and the build cache, while Docker runs | unmarked |
| `podman` | Unused images of the user | unmarked |

**Keep** on the page of a package leaves it out of `orphans`. **Stop keeping** removes nothing, the package then goes with those that need it.

Containers and volumes stay. `? MiB` marks a size known only on removal.

## Optional Packages

**Settings › Optional packages** lists what they add, and installs and removes them, each only where the system fits. One package of a row is enough.

| Feature | Packages | Adds |
|---|---|---|
| AUR | `paru`, `yay` | Builds and updates packages from the AUR |
| Flatpak | `flatpak` | Updates and cleans up Flatpak apps |
| Firmware | `fwupd` | Updates the firmware |
| Mirrors | `reflector` | Ranks the mirrors by speed, country of the time zone |
| Config updates | `meld`, `kdiff3`, `vim` | Merges configuration updates |
| Notifications | `libnotify` | Shows desktop notifications about new updates, questions and failed runs |
| GNOME extension | `gnome-arch-update` | Arch Linux Updates Indicator, shows updates in the top bar |

## Settings

`~/.arch-os/settings.yaml` holds what was chosen, an absent key is the default.

| Key | Values | Default |
|---|---|---|
| `language` | a language code such as `de` | from `LC_ALL`, `LC_MESSAGES`, `LANG` |
| `mode` | `auto`, `light`, `dark`, not on the Linux console | `auto` |
| `theme` | a theme id, not on the Linux console | `default` |
| `text-size` | `auto`, `small`, `medium`, `large`, only in the window | `auto` |
| `usage` | `true`, `false` | `true` |
| `status` | `all`, `important`, `none` | `all` |
| `aur-helper` | `paru`, `yay`, `none` | paru, else yay |
| `aur-review` | `true`, `false` | `true` |
| `diff-tool` | `meld`, `kdiff3`, `vim` | first that works |
| `output` | `compact`, `verbose` | `compact` |
| `notify` | `hourly`, `daily`, `weekly`, `off` | `hourly` |
| `flatpak` | `true`, `false` | `true` |
| `connector` | `true`, `false` | `false` |
| `cleanup` | a part with `true` or `false` | `orphans`, `cache`, `aur`, `flatpak` |
| `hidden-log` | hidden system log messages | none |

An unparsable file is ignored and named under **Settings › About**. A start or `init` switches the timer of the notification with `systemctl --user` where `notify` changed. A timer switched by hand stays as it is.

| Case | Behaviour |
|---|---|
| `notify: hourly` | Checks 2 minutes after the login, then every hour |
| `notify: daily` or `weekly` | Checks once that time has passed since the last check |
| Source that failed | Checked again in the next hour. With updates announced, once their notification is closed or the interval is over |
| Metered connection | No check until it ends, except by `system-manager notify` without `--new` |
| **Update** in the notification | Updates through the **[➜ Connector](#connector)** where a client shows the run. Else, and with unread or unreachable news or only AUR packages to review, opens the window |
| Text of the notification clicked | Opens the window |

## Themes

Every theme has light and dark colours, **Settings › Mode** picks which. `auto` follows the desktop, and is dark over SSH or without the settings portal of the desktop. The theme `default` has GNOME's colours and takes the accent from the desktop, else GNOME's blue. The built-in themes are the files in [`assets/themes/`](../assets/themes). Text and accent meet WCAG AA on their background.

The file `~/.arch-os/themes/<id>.yaml` adds a theme or replaces the built-in one of its id, except `default`. A file with only `light` or only `dark` shows it in every mode.

```yaml
name: Nord
light:
  background: "#ECEFF4"
  surface: "#E5E9F0"
  muted: "#7B88A1"
  text: "#2E3440"
  accent: "#4E6F97"
  success: "#4C7A3D"
  warning: "#9A6B00"
  error: "#A3434D"
dark:
  background: "#2E3440"
  surface: "#3B4252"
  muted: "#7C88A1"
  text: "#D8DEE9"
  accent: "#88C0D0"
  success: "#A3BE8C"
  warning: "#EBCB8B"
  error: "#C56F77"
```

| Slot | Used for |
|---|---|
| `background` | Everything behind |
| `surface` | Bar and scrollbar tracks, the row under the cursor |
| `muted` | Hints, secondary values, disabled rows |
| `text` | Labels and text |
| `accent` | Cursor, title, progress, pending updates |
| `success`, `warning`, `error` | States |

Icons need `ttf-nerd-fonts-symbols` in a terminal, the Linux console gets 16 colours and ASCII.

## Connector

Mainly for the Arch OS extension for GNOME, over D-Bus. Off by default, switched on under **Settings › Connector**. Any program of the session then reads and runs what the interface does through the session bus. The bus starts the service with the first call, and it ends 10 s after the last call or run. A failed run keeps it until `Dismiss`.

| Part | Value |
|---|---|
| Name, interface | `io.github.murkl.SystemManager1` |
| Path | `/io/github/murkl/SystemManager1` |
| Name of a client | `io.github.murkl.SystemManager1.Client` |

A program that shows every run, asks its questions and tells how it failed, whoever started it, takes the name of a client while it does so. Several queue for it. A program that asks without the name asks beside its holder, and the first answer counts.

Texts come in the language of the settings. A record is `a{sv}` without the keys that have no value, a list `av`, a whole number `x`.

### Methods

| Method | Does |
|---|---|
| `Check() → a{sv}` | Reads what needs attention |
| `Operations() → aa{sv}` | Lists the operations |
| `Read(s operation, as arguments) → v` | Runs an operation that only reads |
| `Start(s operation, as arguments) → u` | Starts a run and returns its number |
| `Answer(u question, s text)` | Answers a question |
| `Password(u question) → h` | Returns a socket for the password |
| `Stop(u run)` | Stops a run, as `ctrl+c` does. One whose first password question is open goes away, and `Run` is empty |
| `Output() → as` | Returns the last 300 lines of the run |
| `Dismiss(u run)` | Puts away a run that ended |

A source answers within 120 s or fails. `Read` asks one, for `upgrade list` and `upgrade aur` two, one after another. `Check` asks one, then six at once, then one more. Set the time limit of the call to 3 minutes for `Start`, 5 minutes for `Read` and 8 minutes for `Check`. 16 calls run at once.

| Property | Holds |
|---|---|
| `Version` `s` | Version of the program |
| `Run` `a{sv}` | The run, empty without one, `PropertiesChanged` tells of it at most every 200 ms |

| Signal | Tells |
|---|---|
| `Changed` | A run of the interface with sudo began, or any ended, `Check` may read something else. Sent by the interface, not by the owner of the name |

### Records

| Key of `Check` | Holds |
|---|---|
| `updates` | Pending updates as in `upgrade list`, absent during a run or when not read |
| `failed` | Sources that could not be asked: `aur`, `flatpak` |
| `running` | Area of a run going on, also of the interface |
| `review` | Whether AUR packages need a review |
| `notices` | Records of `page`, which is `reboot` where the system needs one and `finish` where an update was interrupted, `title`, `text`, `level`: `info`, `warning`, `error` |
| `unknown` | Record of what could not be read, each operation with its headline, then the explanation on the next line |

| Key of `Operations` | Holds |
|---|---|
| `operation`, `title` | Name for `Read` or `Start`, text for people |
| `run` | `true` for `Start`, `false` for `Read` |
| `confirm` | Question to ask before the start, then its effect on the next line |
| `needs` | Optional packages it needs |

| Key of `Run` | Holds |
|---|---|
| `id`, `operation`, `title` | Number, name and text of the run |
| `state` | `starting`, `running`, `stopping`, `done`, `stopped`, `failed` |
| `step`, `phase`, `item` | What it does and the package it is at |
| `done`, `total` | Progress of the phase |
| `percent` | Rough progress of the whole run from 1 to 100, which never goes back |
| `risk` | What a stop now may leave behind, to show before it |
| `question` | Open question |
| `headline`, `explanation` | Why it stopped or failed, or what an update left out |
| `page` | Page of the interface that fixes the failure |
| `found` | Packages `repair files` found, for `repair reinstall`, or the one of `packages downgrade` where the next update replaces it |

| Key of `question` | Holds |
|---|---|
| `id`, `text` | Number, new for every question, and text |
| `kind` | `password`, `confirm`, `choice`, `text` |
| `rejected` | The last password was refused, only with `password` |
| `default` | Preselected answer, with `confirm` and `choice` |
| `options` | Records with `value` and `label`, with `choice` |

`confirm` takes `y` or `n`, `choice` a `value` or the default, `text` one line or nothing for the default of the program that asks. A question left open for 10 minutes ends the run as `failed`, the password after the 5 minutes sudo waits.

### Password

1. Wait for a question of the kind `password`
2. Ask the person, then call `Password` with its number
3. Write the password and a line feed to the socket within 10 s and close it

A refused password comes back as a new question with `rejected`, after the last attempt sudo allows the run ends as `failed`. Every run asks anew, the service passes the password on and keeps nothing.

### Reading

| Operation | Arguments | Answer |
|---|---|---|
| `cleanup plan` | parts of **[➜ Clean-Up](#clean-up)**, none for all | `orphans`, `cache`, `aur` as records of `name`, `bytes`, and `docker`, `podman` with `state`: `ready`, `stopped`, `denied`, `failed`. `ready` has `unused` and `bytes`. A part not named stays empty |
| `features probe` | packages, none for all | `packages` as records of `name`, `state` (`ok`, `missing`, `broken` after a failed test start, which not every package gets), `version`, and `facts`, of `desktop`, `gnome` those that hold |
| `features removal` | name | Every package `features remove` takes, first the one installed for the name, fails where pacman refuses |
| `firmware list` | | Records of `device`, `current`, `new`, `summary` |
| `mirrors list` | | `changed` in seconds, `timer` for a weekly ranking, `servers` by host name |
| `mirrors read` | | The mirror list as text |
| `packages installed` | | Records of `name`, `version`, `explicit`, `foreign` |
| `packages search` | regular expression | Records of `repo`, `name`, `version`, `description`, `installed` |
| `packages info` | `sync` and `repo/name`, or `local` and name | Fields as pacman names them |
| `packages versions` | name | `versions` as records of `version`, `location`, `cached`, and `unreachable` for the archive |
| `packages aur-search` | words as one argument | Records of `name`, `version`, `description`, `package_base` and other fields of the AUR |
| `packages aur-info` | names | As `packages aur-search`, with dependencies |
| `packages removal` | packages | Every package `packages remove` takes, those named first, fails where pacman refuses |
| `packages unmet` | dependencies | Those neither installed nor in a repository |
| `packages pkgbuild` | package base | `commit`, and `files` as records of `name`, `text`, `utf8`. A binary file has no `text`. Mark invisible and look-alike characters before showing it |
| `pacnew list` | | Paths of `.pacnew` and `.pacsave` files |
| `pacnew diff` | path of `pacnew list` | Difference as text |
| `services list` | `system` or `user` | Records of `unit`, `description`, `active`, `enabled`, `session`, `user`. The desktop session ends without a unit of `session` |
| `services log` | `system` or `user`, unit | Last 30 records of `time` in microseconds, `ident`, `message` |
| `system errors` | | As `services log`, the last 500 |
| `system state` | | `hostname`, `kernel`, `booted` in seconds, `pacman`, `desktop`, `session`, `reboot`, `unfinished` |
| `upgrade list` | | `updates` as records of `source`, `name`, `old`, `new`, `title`, `branch`, and `failed` |
| `upgrade aur` | | As `upgrade list`, only the AUR |
| `upgrade news` | | Records of `title`, `link`, `date`, `html` |

### Runs

| Operation | Arguments |
|---|---|
| `upgrade run` | none, or `--reviewed` and the AUR packages to build. Without them, and while `review` is `true`, pending updates from the AUR are left out, which `headline` says at the end. The run ends as `failed` where the AUR cannot be asked or another package is being built |
| `packages install` | `repo` or `aur`, then packages |
| `packages remove` | packages |
| `packages change` | `repo:name`, `aur:name`, `remove:name` |
| `packages downgrade` | `location` of `packages versions`. A file only where root alone can change it |
| `packages reason` | `explicit` to keep it or `dependency`, then the package |
| `features install`, `features remove` | name, except `gnome-arch-update` |
| `cleanup run` | parts of **[➜ Clean-Up](#clean-up)** |
| `pacnew take`, `pacnew keep` | path. `take` refuses accounts and `sudoers`, which `system-manager pacnew` merges |
| `mirrors rank` | |
| `mirrors save` | the mirror list as text |
| `services system`, `services user` | `start`, `stop`, `restart`, `enable` or `disable`, then the unit |
| `firmware update` | |
| `repair run`, `repair keyring`, `repair files` | |
| `repair reinstall` | packages |
| `desktop extension-install`, `desktop extension-remove` | none, installs or removes `gnome-arch-update` |
| `system reboot` | |

Show `confirm` before the start, and ask before `stop`, `restart` or `disable` of a unit with `session`. An argument too many, a `--pin` that is malformed, repeats a package base or is of no use to the run, and a package file others could change fail the call, any other wrong argument fails the run.

While `review` is `true`, a run builds an AUR package only as it was shown, an AUR helper from `features install` too. Pass `--pin`, package base, `commit` of `packages pkgbuild` and an empty argument for each package base, dependencies included, before the other arguments. `packages aur-info` names the base of a package. `busctl` needs `--` before `call` for such arguments.

### Errors

| Error | When |
|---|---|
| `io.github.murkl.SystemManager1.Error.Failed` | `Read`, `Start` or `Password` failed: headline, then the explanation on the next line |
| `io.github.murkl.SystemManager1.Error.Disabled` | The connector is off. A run that goes on is still answered |
| `io.github.murkl.SystemManager1.Error.Busy` | A run is going on |
| `io.github.murkl.SystemManager1.Error.Stale` | The run or the question is over |
| `org.freedesktop.DBus.Error.InvalidArgs` | No such operation or answer, or arguments the operation does not take |
| `org.freedesktop.DBus.Error.LimitsExceeded` | 16 readings are under way, or the arguments take more than 128 KiB |

### Examples

Search the repositories:

```sh
busctl --user call io.github.murkl.SystemManager1 /io/github/murkl/SystemManager1 io.github.murkl.SystemManager1 Read sas "packages search" 1 firefox
```

Update the system with GJS, the password read from the input:

```js
import Gio from 'gi://Gio';
import GioUnix from 'gi://GioUnix';
import GLib from 'gi://GLib';

const NAME = 'io.github.murkl.SystemManager1';
const LIMIT = 3 * 60 * 1000;
const manager = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, null,
    NAME, '/io/github/murkl/SystemManager1', NAME, null);
const input = new Gio.DataInputStream({base_stream: new GioUnix.InputStream({fd: 0})});
const loop = new GLib.MainLoop(null, false);
let answered = 0;

function call(method, args) {
    return manager.call_sync(method, args, Gio.DBusCallFlags.NONE, LIMIT, null);
}

function answer(run, {id, kind, text, default: preset}) {
    print(text);
    const [line] = input.read_line_utf8(null);
    if (line === null) {
        call('Stop', new GLib.Variant('(u)', [run]));
        return;
    }
    if (kind !== 'password') {
        call('Answer', new GLib.Variant('(us)', [id, line || (preset ?? '')]));
        return;
    }
    const [, fds] = manager.call_with_unix_fd_list_sync('Password', new GLib.Variant('(u)', [id]),
        Gio.DBusCallFlags.NONE, -1, null, null);
    const socket = new GioUnix.OutputStream({fd: fds.get(0), close_fd: true});
    socket.write_all(`${line}\n`, null);
    socket.close(null);
}

manager.connect('g-properties-changed', () => {
    const run = manager.get_cached_property('Run')?.recursiveUnpack();
    if (!run?.id) {
        loop.quit();
        return;
    }
    if (run.question && run.question.id !== answered) {
        answered = run.question.id;
        answer(run.id, run.question);
    }
    if (['done', 'stopped', 'failed'].includes(run.state)) {
        print(run.headline ?? run.state);
        call('Dismiss', new GLib.Variant('(u)', [run.id]));
        loop.quit();
    }
});
call('Start', new GLib.Variant('(sas)', ['upgrade run', []]));
loop.run();
```

> [!CAUTION]
> The connector does not tell programs apart. Every program on the session bus may start a run and answer its questions, only the password keeps it from root. While the service is not running, a program can take its name and receive the password. The password question names what it is for and the short commit of each pinned AUR package. It counts what does not fit. The setting is no protection against a program that changes `settings.yaml`.

## Files

`SM_HOME` moves `~/.arch-os`, `XDG_DATA_HOME` and `XDG_CONFIG_HOME` the rest.

| Path | Content |
|---|---|
| `~/.arch-os/settings.yaml` | Settings |
| `~/.arch-os/themes/<id>.yaml` | Own themes |
| `~/.arch-os/state.yaml` | News read, updates announced, time of the last check, interval of the timer |
| `~/.arch-os/logs/system-manager.log` | Log, rotated at 2 MiB to `system-manager.log.1` |
| `~/.arch-os/logs/report.txt` | Last bug report |
| `~/.arch-os/news.json` | News seen, for offline |
| `/usr/share/applications/system-manager.desktop` | Menu entry, from the package |
| `/usr/lib/systemd/user/system-manager-notify.{service,timer}` | Update notification, from the package |

## Report a Bug

Write a report right after the failure:

```sh
system-manager report
```

Attach `~/.arch-os/logs/report.txt` to a **[new issue](https://github.com/murkl/arch-os-manager/issues/new/choose)**.

**Note:** _The report holds the kernel, desktop, language, settings, package names and the output of the last runs. The home shows as `~`, passwords are excluded. Issues are public, so read it before attaching it._
