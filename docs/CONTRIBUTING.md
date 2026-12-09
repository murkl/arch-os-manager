# Contributing

`main` is the only long-lived branch. Every change returns as one squashed commit, a release is a version tag.

## Doing the Work

```sh
sudo pacman -S --needed rust shellcheck shfmt yamllint actionlint zizmor gettext gitleaks pacman-contrib  # what make check needs
```

```sh
make check        # the whole gate, as CI runs it in an Arch container
make fmt          # cargo fmt and shfmt
make run          # interface against a throwaway target/home
make build        # release binary
make screenshots  # docs/screenshots/ from example data
make banner       # docs/banner.png, needs chromium, imagemagick, ttf-firacode-nerd
```

`tools/aur.sh` releases the AUR package, `tools/icons.sh` cuts the icon font, `tools/logo.sh` rasters the splash logo.

## Where a Change Belongs

| Path | Holds |
|---|---|
| `scripts/<area>.sh`, `<area>.yaml` | Reading or changing the system, and its declaration |
| `scripts/lib.sh`, `lib.yaml` | Functions and hints more than one script needs |
| `scripts/data/` | Files a script puts in place, `<area>-<name>` |
| `src/ui/`, `src/data/` | Interface, parsers. Nothing in `src/` runs a command |
| `locales/de.po` | German, English is in the code |
| `themes/`, `aur/PKGBUILD` | Themes, AUR package |

## A New Operation

1. `op_<name>` in `scripts/<area>.sh`. A new area is a script that sources `lib.sh` first and ends with `operation "$@"`
2. Its entry under `ops` in `<area>.yaml`, at least `title`
3. Its texts in `locales/de.po`

`make check` fails until all three agree. A query runs without terminal and sudo within 120 s, a run on its own pseudo terminal. A script exits 0, 1 through the trap of `lib.sh`, or a code from 10 under `errors`.

| Key | Meaning |
|---|---|
| `title` | What it does, as a gerund |
| `confirm` | Asked before the run: question, then the irreversible effect |
| `sudo` | Calls `sudo`, so the password is asked first |
| `needs` | Optional packages it needs |
| `steps` | Text shown for `step <key>` |
| `errors`, `declined` | Per exit code: headline, then the next step if any |
| `hints` | A line of the output holding one of `match`: `text`, and the `page` that fixes it |
| `optional` | `features.yaml` only, per group and package: `adds`, the `fact` it is offered on. `probe_<name>` tells whether it works |
| `facts` | `features.yaml` only: why a package is not offered without. `fact_<name>` tells whether it holds |

## Workflow

1. **Branch off `main`**, named after the change: `feat/mirror-countries`
2. **Open a draft pull request against `main`.** Every push runs `Check`
3. **Squash merge** once it passes

## The Title

The title is the one line `main` keeps. The release notes are read from it, per **[Conventional Commits](https://www.conventionalcommits.org)**.

| Title | Version | On the Release Page |
| --- | --- | --- |
| `fix: keep the news while offline` | 2.0.0 → 2.0.1 | Bug Fixes |
| `feat: rank the mirrors of a chosen country` | 2.0.0 → 2.1.0 | Features |
| `feat!: settings move to ~/.config` | 2.0.0 → 3.0.0 | ⚠ BREAKING CHANGES |
| `perf: start the window faster` | 2.0.0 → 2.0.1 | Performance Improvements |
| `docs:` `refactor:` `test:` `build:` `ci:` `chore:` | none | nothing |

Written for users, as a short phrase. The merge description stays empty.

## Releasing

A version tag on an up-to-date `main` releases. `Release` writes the notes, `Publish` pushes the AUR package with `AUR_SSH_KEY` of the environment `aur` and attaches the binary. The notes come from **[murkl/workflows](https://github.com/murkl/workflows)**, checked out next to this project:

```sh
../workflows/notes/notes.sh 2.3.0 && git tag 2.3.0 && git push origin 2.3.0  # notes first, then the tag
```

- Builds in between carry a pre-release such as `2.2.1-dev`
- A failed `Publish` runs again with **Re-run failed jobs**. Tags never move, a fix is a new version
- `Check` runs on every pull request, on `main` and on Monday morning, which alone writes the build cache

## The Repository

**[.github/settings/](../.github/settings)** holds the GitHub configuration, applied by an admin through `make github` with murkl/workflows next to this project.

**Note:** _The social preview `docs/banner.png` is uploaded by hand under **Settings › General › Social preview**, as GitHub has no API for it._
