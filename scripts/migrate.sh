# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

# The Arch OS Manager 1.x, taken over once, and the news cache of 2.3 and
# earlier. When neither is left to take over, remove this file with
# migrate.yaml, src/migrate.rs with its line in src/lib.rs and its calls in
# src/cli.rs and src/ui/app.rs, and aur/arch-os-manager.install with the line
# install= in aur/PKGBUILD.

autostart="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/arch-os.desktop"

# Its own autostart entry, told by what it started.
ours() {
    [ -f "$autostart" ] && grep -qF 'arch-os notify' "$autostart"
}

# What the old manager and the news cache left in its home, the first argument,
# and in the autostart, each as `left` and its path, then its settings that have
# a counterpart, as key and value.
op_read() {
    local home="$1" path key value aur_support="" aur_repo=""
    for path in "${home}/bin" "${home}/config/settings.conf" "${home}/config/blacklist.conf" \
        "${home}/config/kitty.conf" "${home}/database" "${home}/cache/news.xml"; do
        if [ -e "$path" ]; then printf 'left\t%s\n' "$path"; fi
    done
    if ours; then printf 'left\t%s\n' "$autostart"; fi
    if [ ! -f "${home}/config/settings.conf" ]; then return 0; fi
    # A shell file the old manager sourced, read here as text, the value up to a
    # blank or a comment.
    while IFS='=' read -r key value; do
        value="${value%%[[:space:]#]*}"
        case "$key" in
        AUTOSTART_NOTIFY) if [ "$value" = false ]; then printf 'notify\tfalse\n'; fi ;;
        AUR_SUPPORT) aur_support="$value" ;;
        AUR_MANGER_REPO) aur_repo="$value" ;;
        esac
    done <"${home}/config/settings.conf"
    if [ "$aur_support" = false ]; then
        printf 'aur-helper\tnone\n'
    elif [[ "$aur_repo" == yay* ]]; then
        printf 'aur-helper\tyay\n'
    fi
}

# Removes what the old manager and the news cache left in its home, the first
# argument, with the copies an end cut short, and puts the System Manager in its
# place in the GNOME dock.
op_clean() {
    local home="$1"
    rm -rf -- "${home:?}/bin" "${home:?}/database"
    rm -f -- "${home:?}/config/settings.conf" "${home:?}/config/blacklist.conf" "${home:?}/config/kitty.conf"
    if [ -d "${home}/config" ]; then rmdir --ignore-fail-on-non-empty -- "${home}/config"; fi
    rm -f -- "${home:?}/cache/news.xml" "${home:?}"/cache/news.*.new
    if [ -d "${home}/cache" ]; then rmdir --ignore-fail-on-non-empty -- "${home}/cache"; fi
    if ours; then rm -f -- "$autostart"; fi
    dock
}

# The dock's entry of the old manager becomes the System Manager's, or goes
# where the System Manager is in the dock already.
dock() {
    local favorites
    if ! command -v gsettings >/dev/null; then return 0; fi
    favorites="$(on_bus gsettings get org.gnome.shell favorite-apps 2>/dev/null)" || return 0
    if [[ "$favorites" != *"'arch-os.desktop'"* ]]; then return 0; fi
    if [[ "$favorites" == *"'system-manager.desktop'"* ]]; then
        favorites="${favorites//"'arch-os.desktop', "/}"
        favorites="${favorites//", 'arch-os.desktop'"/}"
        favorites="${favorites//"'arch-os.desktop'"/}"
    else
        favorites="${favorites//"'arch-os.desktop'"/"'system-manager.desktop'"}"
    fi
    on_bus gsettings set org.gnome.shell favorite-apps "$favorites"
    if [[ "$(on_bus gsettings get org.gnome.shell favorite-apps)" == *"'arch-os.desktop'"* ]]; then exit 10; fi
}

operation "$@"
