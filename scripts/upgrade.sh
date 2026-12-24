# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

# One update at a time. The one before keeps the lock for a moment after its end.
sm_lock=(--exclusive --wait 3)

# What the AUR would bring, or a line `failed` where it cannot be asked. The helper
# ends with 1 both when nothing is pending and when it failed, and only a failure
# says why. A package pacman ignores stays as it is.
aur_list() {
    local pending name old new rest
    scratch
    pending="$(aur -Qua 2>"${work}/errors")" || true
    if [ -s "${work}/errors" ] && [ -z "$pending" ]; then
        cat "${work}/errors" >&2
        printf 'failed\taur\n'
    fi
    while read -r name old _ new rest; do
        if [ -n "$name" ] && [[ $rest != *'[ignored]'* ]]; then
            printf 'aur\t%s\t%s\t%s\n' "$name" "$old" "$new"
        fi
    done <<<"$pending"
}

# What an update would bring: repo, aur or flatpak, the name, the version now and the
# one to come, for Flatpak then the name it shows and the branch. The AUR or Flatpak,
# where it cannot be asked, is a line `failed` and its name, so the others still count.
# Mirrors out of reach fail the whole check.
op_list() {
    # checkupdates syncs a copy of the databases, so nothing half-synced is
    # left, and ends with 2 when nothing is pending. Two at once, as the timer
    # and the interface may run, share that copy. The AUR and Flatpak are asked
    # beside it and told after it, in this order.
    local status=0 repo
    scratch
    touch "${work}/aur" "${work}/flatpak"
    if [ -n "$SM_AUR" ]; then aur_list >"${work}/aur" 3>&- & fi
    if [ "$SM_FLATPAK" = on ]; then flatpak_list >"${work}/flatpak" 3>&- & fi
    repo="$(flock --wait 100 "${TMPDIR:-/tmp}/checkup-db-${UID}.lock" checkupdates)" || status=$?
    wait
    case "$status" in
    0) while read -r name old _ new; do printf 'repo\t%s\t%s\t%s\n' "$name" "$old" "$new"; done <<<"$repo" ;;
    2) ;;
    *) exit 10 ;;
    esac
    cat "${work}/aur" "${work}/flatpak"
}

# What Flatpak would bring. A version is often missing or unchanged, a commit and
# a name never, and read collapses empty fields between tabs, so the version comes
# last. An app without a name of its own gets the end of its id from Flatpak, as
# Compat.i386 is i386. An id pending in two branches, as a runtime may be, carries
# its branch.
flatpak_list() {
    local installed apps app arch branch commit title version ref old new name
    local -A versions commits titles pending_in
    if ! installed="$(flatpak list --columns=application,arch,branch,active,name,version)" ||
        ! apps="$(flatpak remote-ls --updates --columns=application,arch,branch,commit,version)"; then
        printf 'failed\tflatpak\n'
        return 0
    fi
    while IFS=$'\t' read -r app arch branch commit title version; do
        versions["$app/$arch/$branch"]="$version"
        commits["$app/$arch/$branch"]="$commit"
        titles["$app/$arch/$branch"]="$title"
    done <<<"$installed"
    while IFS=$'\t' read -r app _; do
        if [ -n "$app" ]; then pending_in["$app"]=$((${pending_in["$app"]:-0} + 1)); fi
    done <<<"$apps"
    while IFS=$'\t' read -r app arch branch commit version; do
        if [ -z "$app" ]; then continue; fi
        ref="$app/$arch/$branch"
        old="${versions[$ref]-}" new="$version"
        if [ -z "$old" ] || [ -z "$new" ] || [ "$old" = "$new" ]; then
            old="${commits[$ref]-}" new="$commit"
        fi
        name="$app"
        if [ "${pending_in[$app]}" -gt 1 ]; then name="${app}//${branch}"; fi
        printf 'flatpak\t%s\t%s\t%s\t%s\t%s\n' "$name" "$old" "$new" "${titles[$ref]-}" "$branch"
    done <<<"$apps"
}

# What the AUR would bring, asked anew right before an update.
op_aur() {
    aur_list
}

op_news() {
    fetch https://archlinux.org/feeds/news/ || exit 14
}

# Waits the seconds given at most while an upgrade of this user runs, as the
# update indicator checks a few seconds after pacman, while Flatpak may still
# update. flock ends with 1 when the time runs out.
op_idle() {
    local lock status=0
    lock="$(run_lock)" || return 0
    flock --wait "$1" "$lock" true || status=$?
    case "$status" in
    0) ;;
    1) exit 12 ;;
    *) false ;;
    esac
}

# Repositories first, then what is built on top of them: after --reviewed the AUR
# packages given and no other, else all the helper finds, none while another
# package is built. A failing AUR helper leaves Flatpak still to update. It also fails where nothing is left to do and
# the AUR is out of reach, so what it left decides the end.
op_run() {
    local aur=0 reviewed="" yes
    if taken; then exit 17; fi
    if [ "${1:-}" = --reviewed ]; then
        reviewed=1
        shift
        # Named without a pin, a package is refused like any other that was not shown.
        if [ $# -gt 0 ] && [ "${#sm_pins[@]}" -eq 0 ]; then pin; fi
    fi
    step repo
    sudo pacman -Syu
    if [ -n "$SM_AUR" ] && building; then
        aur=15
    elif [ -n "$SM_AUR" ] && [ $# -gt 0 ]; then
        step aur
        aur_sync -S -- "${@/#/aur/}" || aur=$?
    elif [ -n "$SM_AUR" ] && [ -z "$reviewed" ]; then
        step aur
        aur_sync -Sua || aur=$?
    fi
    if [ "$SM_FLATPAK" = on ]; then
        step flatpak
        if asks; then yes=(); else yes=(--assumeyes --noninteractive); fi
        flatpak update "${yes[@]}"
    fi
    if [ "$aur" -eq 15 ]; then
        exit 15
    elif unreviewed; then
        exit 16
    elif [ "$aur" -ne 0 ]; then
        # A helper that no longer starts, as after a pacman update until it is rebuilt, ends
        # with its own status, so its error names the cause.
        if ! aur --version >/dev/null 2>&1; then exit "$aur"; fi
        case "$(aur_list)" in
        '') ;;
        failed*) exit 13 ;;
        *) exit 11 ;;
        esac
    elif [ -n "$SM_AUR" ] && [ -n "$reviewed" ] && [ $# -eq 0 ]; then
        # A review that could not ask the AUR showed nothing either, and the person may
        # leave out what it could not show.
        case "$(aur_list)" in
        '') ;;
        failed*) exit 13 ;;
        *) exit 18 ;;
        esac
    fi
}

operation "$@"
