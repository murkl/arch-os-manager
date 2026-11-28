# shellcheck shell=bash source=../lib/lib.sh
. "${BASH_SOURCE[0]%/*}/../lib/lib.sh" || exit 1

# Each argument is package=command: a command that answers works, a function of
# these scripts tells by itself. An argument @name asks for the fact of that
# name. All are asked at once, as some take a while to answer, and told in the
# order given.
op_probe() {
    local pair n=0
    scratch
    for pair in "$@"; do
        probe "$pair" >"${work}/${n}" 3>&- &
        n=$((n + 1))
    done
    wait
    for ((n = 0; n < $#; n++)); do printf '%s\n' "$(<"${work}/${n}")"; done
}

# One of them: its line, with the version of a command that answered. pacman
# names the package that provides it, as paru-bin for paru.
probe() {
    local pair="$1" package argv version
    if [[ "$pair" == @* ]]; then
        if "fact_${pair#@}"; then printf '%s\tok\n' "$pair"; else printf '%s\tmissing\n' "$pair"; fi
        return 0
    fi
    package="${pair%%=*}"
    read -ra argv <<<"${pair#*=}"
    if declare -F "${argv[0]}" >/dev/null; then
        if ! "${argv[@]}" >/dev/null; then
            printf '%s\tmissing\n' "$package"
            return 0
        fi
        version="$(pacman -Q -- "$package" 2>/dev/null)" || version=""
        printf '%s\tok\t%s\n' "$package" "${version#* }"
    elif ! command -v "${argv[0]}" >/dev/null; then
        printf '%s\tmissing\n' "$package"
    elif timeout 10 "${argv[@]}" </dev/null >/dev/null 2>&1; then
        version="$(pacman -Q -- "$package" 2>/dev/null)" || version=""
        printf '%s\tok\t%s\n' "$package" "${version#* }"
    else
        printf '%s\tbroken\n' "$package"
    fi
}

# A command only looked up where starting it costs: kdiff3 answers --version in a
# dialog where stderr is no terminal, as in its main.cpp of 1.12, and meld 3.24
# loads Python and GTK for it, over half a second.
found() {
    command -v "$1" >/dev/null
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
    local package="$1" conf report zone country yes
    if behind; then exit 11; fi
    case "$package" in
    paru | yay)
        sudo pacman -S --needed git base-devel
        scratch
        fetch "https://aur.archlinux.org/cgit/aur.git/snapshot/${package}.tar.gz" >"${work}/snapshot.tar.gz" || exit 10
        tar -xzf "${work}/snapshot.tar.gz" -C "$work"
        if [ -n "${sm_pkgbuilds[$package]+set}" ]; then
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
