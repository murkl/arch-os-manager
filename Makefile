SHELL       := bash
.SHELLFLAGS := -eu -o pipefail -c

# Bash: the scripts the runtime runs and the tools.
BASH_SCRIPTS  := $(wildcard scripts/*.sh scripts/data/*.sh tools/*.sh)

.PHONY: all build run test lint fmt clean

all: build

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

# Every script against its declaration, every text against its translation, and
# what a mistake in would cost a system.
test:
	cargo test --locked

lint:
	cargo clippy --all-targets --locked -- -D warnings
	shellcheck -S style $(BASH_SCRIPTS)

fmt:
	cargo fmt
	shfmt -w $(BASH_SCRIPTS)

clean:
	cargo clean
