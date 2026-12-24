SHELL       := bash
.SHELLFLAGS := -eu -o pipefail -c

# A build without a version is a pre-release of the patch after the last release tag, and
# without a tag in reach the program names none.
export SM_VERSION ?= $(shell git describe --tags --abbrev=0 --match '[0-9]*.[0-9]*.[0-9]*' 2>/dev/null | awk -F. '{ print $$1 "." $$2 "." $$3 + 1 "-dev" }')

.PHONY: all deps build run test lint clean

all: build

# What the AUR package depends on and builds with, and the linters.
deps:
	source aur/PKGBUILD && sudo pacman -S --needed --noconfirm "$${depends[@]}" "$${makedepends[@]}" shellcheck shfmt

build:
	cargo build --release --locked

# Against a throwaway configuration, the menu entry and the timer included, and
# so the data and settings of this user that what it runs reads, such as
# Flatpak's installation of this user and paru.conf. What it runs still runs on
# this machine. GSettings goes to a file there: on the session's dconf it would
# write the real database and read the throwaway one. Flatpak's exports join the
# search path as systemd's generator puts them there for a session, or Flatpak
# warns at every change.
run:
	export SM_HOME="$(CURDIR)/target/home" XDG_DATA_HOME="$(CURDIR)/target/home/data" \
		XDG_CONFIG_HOME="$(CURDIR)/target/home/config" GSETTINGS_BACKEND=keyfile; \
	if command -v flatpak >/dev/null; then \
		while IFS= read -r line; do export "$$line"; done < <(GIO_USE_VFS=local flatpak --print-updated-env); \
	fi; \
	cargo run -- $(ARGS)

# Every operation against stand-ins for what it runs, every text against its
# translation, and what a mistake in would cost a system.
test:
	cargo test --locked

lint:
	cargo fmt --check
	shfmt -d aur/release.sh
	cargo clippy --all-targets --locked -- -D warnings
	shellcheck -S style aur/release.sh

clean:
	cargo clean
