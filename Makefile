SHELL       := bash
.SHELLFLAGS := -eu -o pipefail -c

# A build without a version is a pre-release of the patch after the last release tag, and
# without a tag in reach the program names none.
export SM_VERSION ?= $(shell git describe --tags --abbrev=0 --match '[0-9]*.[0-9]*.[0-9]*' 2>/dev/null | awk -F. '{ print $$1 "." $$2 "." $$3 + 1 "-dev" }')

.PHONY: all deps build run pot test lint package publish clean

all: build

# What the AUR package depends on and builds with, and the linters.
deps:
	source aur/PKGBUILD && sudo pacman -S --needed --noconfirm "$${depends[@]}" "$${makedepends[@]}" gettext desktop-file-utils shellcheck shfmt

# Every crate names its file where it can panic, below cargo's folder in the home of who
# builds. A neutral folder stands for it, after the flags the environment brings.
build: export RUSTFLAGS += --remap-path-prefix=$(or $(CARGO_HOME),$(HOME)/.cargo)=/cargo
build:
	cargo build --release --locked
	mkdir -p target/po
	cp po/*.po target/po
	basename -s .po po/*.po >target/po/LINGUAS
	msgfmt --desktop --template=assets/system-manager.desktop -d target/po -o target/system-manager.desktop

# Against a throwaway configuration, GSettings included, though what it runs still runs on this
# machine. The menu entry and the timer come with the package and stay as they are. Flatpak's
# exports join the search path as systemd's generator puts them there for a session, or Flatpak
# warns at every change.
run:
	export SM_HOME="$(CURDIR)/target/home" XDG_DATA_HOME="$(CURDIR)/target/home/data" \
		XDG_CONFIG_HOME="$(CURDIR)/target/home/config" GSETTINGS_BACKEND=keyfile; \
	if command -v flatpak >/dev/null; then \
		while IFS= read -r line; do export "$$line"; done < <(GIO_USE_VFS=local flatpak --print-updated-env); \
	fi; \
	cargo run -- $(ARGS)

# Every text of the program for the translators, after a change to one.
pot:
	UPDATE_POT=1 cargo test --locked the_template_holds_every_text

# Every operation against stand-ins for what it runs, every translation against its
# text, and what a mistake in would cost a system.
test:
	cargo test --locked

lint:
	cargo fmt --check
	shfmt -d aur/release.sh
	cargo clippy --all-targets --locked -- -D warnings
	shellcheck -S style aur/release.sh
	desktop-file-validate assets/system-manager.desktop
	for po in po/*.po; do msgfmt -o /dev/null "$$po"; done

# The AUR package of the pushed tag VERSION in dist/aur, and its program for the release page.
package:
	aur/release.sh package "$(VERSION)"
	cp dist/aur/root/usr/bin/system-manager "dist/system-manager-$(VERSION)-x86_64"

publish:
	aur/release.sh publish

clean:
	cargo clean
	rm -rf dist
