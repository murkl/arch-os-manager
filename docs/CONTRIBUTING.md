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
| `make lint` | Checks formatting, clippy and shellcheck |
| `make test` | Checks the scripts against their declaration, the texts against the translation |
| `make build` | Builds the release binary |
| `make clean` | Removes every build output |

**Note:** _Pull requests run `make lint` and `make test`. Run an update in a virtual machine before a merge._

### Layout

| Path | Holds |
|---|---|
| `scripts/<area>.sh`, `<area>.yaml` | Script that reads or changes the system, and its declaration |
| `scripts/lib.sh`, `lib.yaml` | Functions and hints more than one script needs |
| `scripts/data/` | Files a script reads or puts in place, `<area>-<name>` |
| `src/ui/`, `src/data/` | Interface, parsers. Nothing in `src/` runs a command |
| `locales/de.po` | German, English is in the code |
| `themes/`, `aur/PKGBUILD` | Themes, AUR package |

### A New Operation

1. `op_<name>` in `scripts/<area>.sh`. A new area is a script that sources `lib.sh` first and ends with `operation "$@"`
2. Its entry under `ops` in `<area>.yaml`, at least `title`
3. Its texts in `locales/de.po`

`make test` fails until all three agree. A query runs without terminal and sudo within 120 s, a run on its own pseudo terminal. A script exits 0, 1 through the trap of `lib.sh`, or a code from 10 under `errors`.

| Key | Meaning |
|---|---|
| `title` | What it does, as a gerund |
| `confirm` | Asked before the run: question, then the irreversible effect |
| `sudo` | Calls `sudo`. The password is asked first |
| `needs` | Optional packages it needs |
| `steps` | Text shown for `step <key>` |
| `errors`, `declined` | Per exit code: headline, then the next step if any |
| `hints` | A line of the output holding one of `match`: `text`, and the `page` that fixes it |
| `optional` | `features.yaml` only, per group and package: `adds`, the `fact` it is offered on. `probe_<name>` tells whether it works |
| `facts` | `features.yaml` only: why a package is not offered without. `fact_<name>` tells whether it holds |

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
