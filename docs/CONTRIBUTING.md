# Contributing

`main` is the only long-lived branch. Every change returns to it as one squash commit. A release is a version tag.

## Development

Install git and make:

```sh
sudo pacman -S --needed git make
```

| Command | Does |
| --- | --- |
| `make deps` | Installs the packages of the targets below |
| `make run` | Starts the interface against a throwaway `target/home` |
| `make lint` | Checks formatting, clippy, shellcheck, msgfmt and the menu entry |
| `make pot` | Collects the texts for the translators in `po/system-manager.pot` |
| `make test` | Checks the operations against stand-ins, the translations against the texts |
| `make build` | Builds the release binary and the translated menu entry |
| `make install` | Installs that build, below `DESTDIR` if set |
| `make uninstall` | Removes what `make install` installs |
| `make package VERSION=<tag>` | Builds the AUR package of the pushed tag that is checked out, in `dist/aur` |
| `make publish` | Pushes that package to the AUR, run by the release |
| `make clean` | Removes every build output |

**Note:** _Pull requests run `make lint` and `make test`. Run an update in a virtual machine before a merge._

### Layout

| Path | Holds |
|---|---|
| `src/*.rs` | Command line, what the program offers to open, settings, state, log, translation, notification |
| `src/ops/<area>.rs` | Operations that read or change the system, and their declaration |
| `src/ops/exec.rs` | Starts the programs of an operation |
| `src/ops/link.rs` | What the interface and an operation tell each other |
| `src/ops/aur.rs`, `src/ops/sudo.rs` | AUR builds and the password, shared by the areas |
| `src/run/` | Runs an operation as a query or on a terminal |
| `src/data/` | Types of the answers, parsers of longer program output |
| `src/ui/` | Interface: its pages in `pages/`, what they are built from in `widgets/` |
| `src/connector/` | Interface for other programs on the session bus |
| `tests/integration/cli.rs` | Command line against a throwaway home |
| `tests/integration/connector.rs` | Connector on a bus of its own |
| `tests/integration/<area>.rs` | Operations against stand-ins for what they start |
| `assets/` | Fonts, icons, themes, menu entry, timer of the notification, service and interface file of the connector |
| `po/` | Texts for the translators and the translations, embedded by `build.rs`. English is in the code |
| `aur/PKGBUILD` | AUR package |

An operation reads single lines itself. What parses more goes beside its type in `src/data/`, tested against real output.

### A New Operation

1. A function in `src/ops/<area>.rs` and its `Operation` in `AREA`, at least name and title. A new area is a module with an `AREA`, listed in `AREAS` of `src/ops/mod.rs`
2. A constant for its callers: `pub const RUN: Op = AREA.op("run");`. For a query with the type of its answer from `src/data/`, `pub const LIST: Query<Mirrors> = AREA.query("list");`, and `LIST.tell(&answer)` in the function
3. Its texts: merge Weblate's open pull request, run `make pot`, then translate them in `po/de.po`. Weblate updates the other languages
4. Its test in `tests/integration/<area>.rs`, a new file listed in `main.rs` beside it
5. Its place in `src/connector/read.rs`: `READS` for a query, `RUNS` for a run, `REFUSED` for what no client may call, also `SOURCED` for a query that takes the AUR helper or Flatpak, and its row in the **[➜ Reference](REFERENCE.md#connector)**

`make test` fails until `make pot` has collected every text. A text without a translation shows in English. A query runs without terminal and sudo within 120 s, unless its caller sets another limit, a run on its own pseudo terminal. An operation ends with 0, with 1 where a program failed, or with a code from 10 under `errors`.

**Note:** _The fields of `Operation` and `Area` in `src/ops/mod.rs` name what else it declares. Optional packages are `OPTIONAL` in `src/ops/features.rs`, each under the feature it adds._

### A New Icon

The window draws icons from a font that holds only those of `src/ui/icon.rs`. After a change there, cut it anew with `python-fonttools` and `ttf-nerd-fonts-symbols-mono`:

```sh
pyftsubset /usr/share/fonts/TTF/SymbolsNerdFontMono-Regular.ttf \
  --unicodes="$(grep -oP '\\u\{\K\w+(?=\}")' src/ui/icon.rs | paste -sd,)" \
  --output-file=assets/fonts/SymbolsNerdFontMono-3.5.1-Icons.ttf
```

### A New Language

Add it on **[➜ Weblate](https://hosted.weblate.org/engage/arch-os/)** and translate there. Weblate opens the pull request with `po/<code>.po`.

A language appears once 80% of its texts are translated, so an unfinished file can be merged. `msgid "English"` gets the language's own name, such as `Français`.

## Workflow

1. **Branch off `main`**, named after the change: `feat/mirror-countries`
2. **Open a pull request against `main`** and squash merge

### Title

The title is the one line `main` keeps, per **[Conventional Commits](https://www.conventionalcommits.org)**. The release notes list it.

| Title | Version |
| --- | --- |
| `fix: keep the news while offline` | 2.0.0 → 2.0.1 |
| `feat: rank the mirrors of a chosen country` | 2.0.0 → 2.1.0 |
| `feat!: settings move to ~/.config` | 2.0.0 → 3.0.0 |
| `perf: start the window faster` | 2.0.0 → 2.0.1 |
| `docs:` `refactor:` `test:` `build:` `ci:` `chore:` | none |

Write it for users, as a short phrase. Leave the merge description empty.

## Release

Push a version tag on an up-to-date `main` to release:

```sh
git tag 2.3.0 && git push origin 2.3.0
```

`Publish` writes the release with the notes GitHub generates, pushes the AUR package with `AUR_SSH_KEY` of the environment `aur` and attaches the binary.

- Builds in between carry a pre-release such as `2.2.1-dev`
- Re-run a failed `Publish` with **Re-run failed jobs**. Tags never move, a fix is a new version
