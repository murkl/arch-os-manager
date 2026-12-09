# shellcheck shell=bash
# Sourced first by every script: strict mode, the C locale, the events on fd 3,
# the operations, and what more than one script needs.

set -Eeuo pipefail
shopt -s inherit_errexit nullglob
export LC_ALL=C.UTF-8

# An unexpected failure: code, file as upgrade.sh, line, command, with no
# trace of its own. Nested shells report from the inside out, so the runtime
# reads the first line.
trap '{ sm_failed $? "$LINENO" "$BASH_COMMAND"; } 6>/dev/null' ERR
sm_failed() {
    local frame=1 line="$2" file
    # Within a helper of this file, the line is the script's that called it.
    while [[ ${BASH_SOURCE[frame]} == */lib.sh && -n ${BASH_SOURCE[frame + 1]:-} ]]; do
        line="${BASH_LINENO[frame]}"
        frame=$((frame + 1))
    done
    file="${BASH_SOURCE[frame]}"
    printf 'fail\t%s\t%s\t%s\t%s\n' "$1" "${file##*/}" "$line" "$3" >&3
    exit 1
}

# Runs the operation the first argument names: the function op_<name>, a dash
# in the name an underscore in the function.
operation() {
    local name="${1:-}"
    if ! declare -F "op_${name//-/_}" >/dev/null; then
        echo "no operation '${name}'" >&2
        exit 2
    fi
    shift
    # PKGBUILDs the person edited come first, each as --pkgbuild <base> <text>.
    declare -ga sm_bases=() sm_built=()
    declare -gA sm_pkgbuilds=()
    while [ "${1:-}" = --pkgbuild ]; do
        if [ $# -lt 3 ]; then
            echo "--pkgbuild needs a base and a text" >&2
            exit 2
        fi
        sm_bases+=("$2")
        sm_pkgbuilds["$2"]="$3"
        shift 3
    done
    sm_hold
    sm_sudo
    sm_commands
    "op_${name//-/_}" "$@"
}

# Whether tools prompt, as with verbose output. Else a script spares each prompt
# with the tool's flag: `if asks; then yes=(); else yes=(--noconfirm); fi`.
asks() {
    [ "${SM_TERMINAL:-}" = on ]
}

# A closed terminal stops no run: sudo passes pacman no hangup. A run that
# elevates, named by $SM_RUN, holds its run_lock, shared so runs never wait for
# each other, and where logind answers shutdown and sleep off, each through a
# process that ends with the script.
sm_hold() {
    local lock held
    trap '' HUP
    if [ -z "${SM_RUN:-}" ]; then return 0; fi
    if lock="$(run_lock)"; then
        exec {held}>>"$lock"
        flock --shared "$held"
        tail --pid=$$ -f /dev/null </dev/null >/dev/null 2>&1 3>&- 4<&- 5<&- &
        exec {held}>&-
    fi
    if ! systemd-inhibit --list >/dev/null 2>&1; then return 0; fi
    systemd-inhibit --what=shutdown:sleep --mode=block --who="System Manager" --why="$SM_RUN" \
        tail --pid=$$ -f /dev/null </dev/null >/dev/null 2>&1 3>&- 4<&- 5<&- &
}

# A run that elevates with the password held gets it on fd 4 and fd 5, never on
# the terminal, where any program of the run could ask for it in sudo's words.
# sudo takes it from fd 4, and the program renews sudo's time stamp from fd 5
# each minute while this shell lives. A refusal goes to fd 3 as `refused`, and
# sudo then asks the person.
sm_sudo() {
    if [ "${SM_PASSWORD:-}" != on ]; then return 0; fi
    unset SM_PASSWORD
    if ! sudo --stdin --prompt= --validate <&4; then
        printf 'refused\n' >&3
    elif [ -n "${SM_PROGRAM:-}" ]; then
        "$SM_PROGRAM" sudo-renew "$$" 60 "${BASH_SOURCE[0]%/*}/system.sh" \
            <&5 >/dev/null 2>&1 3>&- 4<&- 5<&- &
    fi
    exec 4<&- 5<&-
}

# The lock a run of this script holds, for a query to wait on, in this user's
# runtime folder, which only this user writes. None without one, as for root
# through sudo.
run_lock() {
    local script="${BASH_SOURCE[-1]##*/}"
    if ! [ -O "${XDG_RUNTIME_DIR:-}" ]; then return 1; fi
    echo "${XDG_RUNTIME_DIR}/system-manager-${script%.sh}.lock"
}

# Names each program a run starts through xtrace on fd 6, with verbose output on
# the terminal, else on fd 3. PS4 starts with a line break, as bash repeats its
# first character per level of nesting, and on the terminal leaves the command
# unstyled, as xtrace ends the line without a reset. In a trap bash runs sm_trace
# for the command the trap interrupted, so the traps of this file send fd 6 to
# /dev/null.
sm_commands() {
    case "${SM_TERMINAL:-}" in
    on)
        exec 6>&2
        PS4=$'\n\e[1;36m$\e[0m '
        ;;
    off)
        exec 6>&3
        PS4=$'\ncmd\t'
        ;;
    *) return 0 ;;
    esac
    BASH_XTRACEFD=6
    declare -gA sm_kinds=()
    set -o functrace
    trap '{ sm_trace; } 6>/dev/null' DEBUG
}

# Before every command: xtrace on for a program on the PATH, off for a builtin, a
# function or the script's own logic. A program named through one variable, as
# the AUR helper is, is read through it. Each word is looked up once, as the
# lookup forks.
sm_trace() {
    local word="${BASH_COMMAND%% *}" name
    if [[ $word =~ ^\"\$([A-Za-z_][A-Za-z0-9_]*)\"$ ]]; then
        name="${BASH_REMATCH[1]}"
        word="${!name:-}"
    fi
    if [ -n "$word" ] && [ "${sm_kinds[$word]=$(type -t "$word" || true)}" = file ]; then
        set -x
    else
        set +x
    fi
}

# The phase a run is in. The sentence for it is in the operation's steps.
step() {
    printf 'step\t%s\n' "$1" >&3
}

# Names what a run found, for what may come after it.
found() {
    printf 'found\t%s\n' "$1" >&3
}

# Whether the package lists are newer than the system, as after an update that
# broke off: pacman -S would then mix versions. pacman ends with 1 when nothing
# is pending, and a package it ignores stays as it is.
behind() {
    local pending
    pending="$(pacman -Qu)" || allow 1
    pending="$(grep -v ' \[ignored\]$' <<<"$pending")" || allow 1
    [ -n "$pending" ]
}

# Whether a package is being built. An AUR helper builds in one folder per
# package and clears it first, so a second build of it breaks the first, and it
# holds no lock while makepkg runs. pgrep ends with 1 when nothing matches, and
# a condition turns off errexit, so any other end fails here.
building() {
    local status=0
    pgrep -x makepkg >/dev/null || status=$?
    case "$status" in
    0) return 0 ;;
    1) return 1 ;;
    *) sm_failed "$status" "$LINENO" "pgrep -x makepkg" ;;
    esac
}

# The status of the command before, unless it is one of the codes named, by
# which that command says nothing went wrong: `cmd || allow 1`.
allow() {
    local status=$?
    for code; do
        if [ "$status" -eq "$code" ]; then return 0; fi
    done
    return "$status"
}

# A folder of the operation's own as $work, removed when it ends.
scratch() {
    work="$(mktemp -d)"
    trap '{ rm -rf "$work"; } 6>/dev/null' EXIT
}

# Resolve the two-file editor as one external executable, including paths with spaces.
difftool_path() {
    local path
    path="$(type -P -- "$1")" && [[ -f $path && -x $path ]] && printf '%s\n' "$path"
}

# Every request leaving the machine, bound to https, redirects included.
fetch() {
    curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 "$@"
}

# The AUR helper chosen in the settings, empty for none.
aur() {
    "$SM_AUR" "$@"
}

# The helper on AUR packages, without its own review: the interface shows the
# PKGBUILDs before. One the person edited is built first, and the helper leaves
# its packages out, so with nothing left after `--` it does not run.
aur_sync() {
    local base arg
    local -a args=()
    if [ "${#sm_bases[@]}" -gt 0 ]; then scratch; fi
    for base in "${sm_bases[@]}"; do aur_edited "$base" "$@" || return; done
    for arg; do
        if [[ " ${sm_built[*]} " != *" ${arg#aur/} "* ]]; then args+=("$arg"); fi
    done
    if [ "${#sm_bases[@]}" -gt 0 ] && [ "${args[-1]}" = -- ]; then return 0; fi
    aur_helper "${args[@]}"
}

# The helper without its review. In verbose output the person answers its menus
# on the terminal, which the runtime shows from the line `terminal on` on fd 3
# until `terminal off`.
aur_helper() {
    local status=0
    local -a skip
    case "$SM_AUR" in
    paru) skip=(--skipreview) ;;
    yay) skip=(--answerclean None --answerdiff None --answeredit None) ;;
    esac
    if ! asks; then
        aur "${skip[@]}" "$@"
        return
    fi
    printf 'terminal\ton\n' >&3
    aur "${skip[@]}" "$@" || status=$?
    printf 'terminal\toff\n' >&3
    return "$status"
}

# An edited PKGBUILD, built from the AUR snapshot of its base with the text the
# person saw. What it needs and is missing comes first through the helper, as
# dependencies. Of the packages it builds, those asked for after the base or
# installed go in, as the helper takes them. Built only for what was asked for,
# all go in as dependencies. Its packages go to sm_built. pacman -T ends with
# 127 when one is missing.
aur_edited() {
    local base="$1" srcinfo missing name list file installed yes
    local -a needs names files=() others=() reason=()
    shift
    fetch "https://aur.archlinux.org/cgit/aur.git/snapshot/${base}.tar.gz" >"${work}/${base}.tar.gz" || return
    tar -xzf "${work}/${base}.tar.gz" -C "$work" || return
    printf '%s' "${sm_pkgbuilds[$base]}" >"${work}/${base}/PKGBUILD" || return
    srcinfo="$(cd "${work}/${base}" && makepkg --printsrcinfo)" || return
    mapfile -t needs < <(sed -nE "s/^\t(make|check)?depends(_$(uname -m))? = //p" <<<"$srcinfo")
    if [ "${#needs[@]}" -gt 0 ]; then
        missing="$(pacman -T -- "${needs[@]}")" || allow 127 || return
        if [ -n "$missing" ]; then
            mapfile -t needs <<<"$missing"
            aur_helper -S --asdeps --needed -- "${needs[@]%%[<>=]*}" || return
        fi
    fi
    if asks; then yes=(); else yes=(--noconfirm); fi
    (cd "${work}/${base}" && makepkg --syncdeps "${yes[@]}") || return
    # Every file it built, a debug package included, named <name>-<version>-<release>-<arch>.
    list="$(cd "${work}/${base}" && makepkg --packagelist)" || return
    installed="$(pacman -Qq)" || return
    mapfile -t names < <(sed -n 's/^pkgname = //p' <<<"$srcinfo")
    sm_built+=("${names[@]}")
    while read -r file; do
        name="${file##*/}"
        name="${name%-*-*-*}"
        if [[ " ${names[*]} " != *" ${name} "* ]]; then continue; fi
        if [[ " $* " == *" aur/${name} "* ]] || grep -qFx -- "$name" <<<"$installed"; then
            files+=("$file")
        else
            others+=("$file")
        fi
    done <<<"$list"
    if [ "${#files[@]}" -eq 0 ]; then
        files=("${others[@]}")
        reason=(--asdeps)
    fi
    sudo pacman -U "${reason[@]}" "${yes[@]}" -- "${files[@]}" || return
}

# Runs what reads or writes GSettings on the session bus, or where none answers,
# as in an installer's chroot, on a private one, which dconf writes to this
# user's database all the same. `man dbus-run-session`
on_bus() {
    if [ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || [ -S "${XDG_RUNTIME_DIR:-}/bus" ]; then
        "$@"
    else
        dbus-run-session -- "$@"
    fi
}

# The GNOME extension that shows pending updates in the top bar.
ARCH_UPDATE=arch-update@RaphaelRochet

# Its folder where it is installed, this user's before the system's.
arch_update_dir() {
    local base
    for base in "${XDG_DATA_HOME:-$HOME/.local/share}" /usr/share; do
        if [ -f "${base}/gnome-shell/extensions/${ARCH_UPDATE}/metadata.json" ]; then
            printf '%s\n' "${base}/gnome-shell/extensions/${ARCH_UPDATE}"
            return 0
        fi
    done
    return 1
}
