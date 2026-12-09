# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

list="${SM_MIRRORLIST:-/etc/pacman.d/mirrorlist}"

op_list() {
    local changed
    changed="$(stat -c %Y "$list")"
    printf 'changed\t%s\n' "$changed"
    if systemctl is-enabled --quiet reflector.timer 2>/dev/null; then printf 'timer\ton\n'; else printf 'timer\toff\n'; fi
    sed -n 's/^[[:space:]]*Server[[:space:]]*=[[:space:]]*/server\t/p' "$list"
}

# reflector.service reads /etc/xdg/reflector/reflector.conf, as installing
# reflector here writes it or as the person keeps it. A start that a condition
# skips, such as being offline, succeeds, so the list tells whether it ran.
op_rank() {
    local before
    before="$(stat -c %y -- "$list" 2>/dev/null || true)"
    sudo systemctl start reflector.service || exit 11
    if [ "$(stat -c %y -- "$list" 2>/dev/null || true)" = "$before" ]; then exit 10; fi
}

op_read() {
    cat -- "$list"
}

# A list without a server would stop every update, so it is not written. The new
# list lies beside the old one and takes its place in one rename.
op_save() {
    scratch
    printf '%s' "$1" >"${work}/list"
    grep -Eq '^[[:space:]]*Server[[:space:]]*=' "${work}/list" || exit 12
    sudo install -m 644 -T -- "${work}/list" "${list}.new"
    sudo mv -f -- "${list}.new" "$list"
}

operation "$@"
