# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

# Each argument is a package, asked through its probe_<name>, a dash in the name
# an underscore in the function, or @name for the fact of that name. All are
# asked at once, as some take a while to answer, and told in the order given.
op_probe() {
    local name n=0
    # A name without its function ends here, as its 127 would read as missing.
    for name in "$@"; do
        case "$name" in
        @*) declare -F "fact_${name#@}" >/dev/null ;;
        *) declare -F "probe_${name//-/_}" >/dev/null ;;
        esac
    done
    scratch
    for name in "$@"; do
        probe "$name" >"${work}/${n}" 3>&- &
        n=$((n + 1))
    done
    wait
    for ((n = 0; n < $#; n++)); do printf '%s\n' "$(<"${work}/${n}")"; done
}

# One of them: its line, with the version where it works. pacman names the
# package that provides it, as paru-bin for paru. A probe ends with 127 where
# its package is missing, and with anything else but 0 where it is broken.
probe() {
    local name="$1" status=0 version
    if [[ "$name" == @* ]]; then
        if "fact_${name#@}"; then printf '%s\tok\n' "$name"; else printf '%s\tmissing\n' "$name"; fi
        return 0
    fi
    "probe_${name//-/_}" </dev/null >/dev/null 2>&1 || status=$?
    case "$status" in
    0)
        version="$(pacman -Q -- "$name" 2>/dev/null)" || version=""
        printf '%s\tok\t%s\n' "$name" "${version#* }"
        ;;
    127) printf '%s\tmissing\n' "$name" ;;
    *) printf '%s\tbroken\n' "$name" ;;
    esac
}

# A command on the PATH, else 127.
installed() {
    command -v "$1" >/dev/null || return 127
}

# A command that answers within ten seconds. One that is there and does not ends
# with 1 whatever its own status, as the loader ends with 127 for a missing
# library.
answers() {
    installed "$1" || return
    timeout 10 "$@" || return 1
}

probe_paru() {
    answers paru --version
}

probe_yay() {
    answers yay --version
}

probe_reflector() {
    answers reflector --help
}

probe_flatpak() {
    answers flatpak --version
}

probe_fwupd() {
    answers fwupdmgr --version
}

probe_gnome_arch_update() {
    arch_update_dir || return 127
}

probe_libnotify() {
    answers notify-send --version
}

# Only looked up, as starting it costs: meld 3.24 loads Python and GTK for
# --version, over half a second.
probe_meld() {
    installed meld
}

# Only looked up: kdiff3 answers --version in a dialog where stderr is no
# terminal, as in its main.cpp of 1.12.
probe_kdiff3() {
    installed kdiff3
}

probe_vim() {
    answers vim --version
}

# Custom editors need no desktop or standard --version option.
fact_difftool() {
    [[ -n ${DIFFTOOL:-} ]] && difftool_path "$DIFFTOOL" >/dev/null
}

fact_desktop() {
    local sessions=(/usr/share/wayland-sessions/*.desktop /usr/share/xsessions/*.desktop)
    [ "${#sessions[@]}" -gt 0 ]
}

# The window speaks Wayland only.
fact_wayland() {
    local sessions=(/usr/share/wayland-sessions/*.desktop)
    [ "${#sessions[@]}" -gt 0 ]
}

fact_gnome() {
    command -v gnome-shell >/dev/null
}

# An optional package, set up as recommended. An AUR helper is built here from
# source, as a -bin build breaks at the next libalpm soname, and its build
# dependencies go again.
op_install() {
    local package="$1" snapshot conf report zone country yes
    if behind; then exit 11; fi
    case "$package" in
    paru | yay)
        sudo pacman -S --needed git base-devel
        snapshot="$package"
        if [ -n "${sm_pins[$package]:-}" ]; then
            snapshot="aur-${sm_pins[$package]}"
        else
            scratch
        fi
        fetch "https://aur.archlinux.org/cgit/aur.git/snapshot/${snapshot}.tar.gz" >"${work}/snapshot.tar.gz" || exit 10
        mkdir "${work}/${package}"
        tar -xzf "${work}/snapshot.tar.gz" -C "${work}/${package}" --strip-components=1
        if [ -n "${sm_pkgbuilds[$package]:-}" ]; then
            printf '%s' "${sm_pkgbuilds[$package]}" >"${work}/${package}/PKGBUILD"
        fi
        if asks; then yes=(); else yes=(--noconfirm); fi
        (cd "${work}/${package}" && makepkg --syncdeps --install --rmdeps "${yes[@]}")
        ;;
    *) sudo pacman -S --needed -- "$package" ;;
    esac

    # reflector's own configuration ranks by age, worldwide. As packaged, it gets
    # lines appended, which have the last word: by speed, within the country
    # zone.tab names for the time zone where Arch has a mirror there. One whose
    # content pacman finds changed stays. pacman ends with 1 on altered files of
    # the package itself.
    if [ "$package" = reflector ]; then
        conf=/etc/xdg/reflector/reflector.conf
        report="$(pacman -Qkk reflector 2>&1)" || allow 1
        if grep -qE "^backup file: reflector: ${conf//./\\.} \((Size|[A-Z0-9]* checksum) mismatch\)$" <<<"$report"; then
            printf 'kept\t%s\n' "$conf"
        else
            zone="$(readlink /etc/localtime)" || zone=""
            country="$(awk -v zone="${zone#*zoneinfo/}" '!/^#/ && $3 == zone { print $1 }' /usr/share/zoneinfo/zone.tab)"
            if [ -n "$country" ] && ! reflector --list-countries 2>/dev/null |
                awk -v code="$country" '$(NF - 1) == code { found = 1 } END { exit !found }'; then
                country=""
            fi
            {
                printf '%s\n' '' '# System Manager' '--age 12' '--latest 10' '--sort rate'
                if [ -n "$country" ]; then printf -- '--country %s\n' "$country"; fi
            } | sudo tee -a "$conf" >/dev/null
        fi
        sudo systemctl enable --now reflector.timer
    fi
    # Without its timer, fwupd knows only the firmware of its last look.
    if [ "$package" = fwupd ]; then sudo systemctl enable --now fwupd-refresh.timer; fi
}

# What a package started goes with it. An AUR helper may be its -bin or -git
# package, so the owner of its command decides. Any other is the package pacman
# finds for the name, as neovim-symlinks provides vim.
op_remove() {
    local package="$1"
    case "$package" in
    paru | yay) package="$(pacman -Qqo -- "$(command -v "$package")")" ;;
    reflector) sudo systemctl disable --now reflector.timer ;;
    fwupd) sudo systemctl disable --now fwupd-refresh.timer ;;
    *) package="$(pacman -Qq -- "$package")" ;;
    esac
    sudo pacman -Rns -- "$package"
}

operation "$@"
