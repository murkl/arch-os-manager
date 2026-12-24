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
    # What was reviewed comes first, each as --pin <base> <commit> <PKGBUILD>, the
    # last the file as the person edited it, else empty.
    declare -gA sm_pins=() sm_pkgbuilds=()
    while [ "${1:-}" = --pin ]; do
        if [ $# -lt 4 ]; then
            echo "--pin needs a base, a commit and a file" >&2
            exit 2
        fi
        sm_pins["$2"]="$3"
        sm_pkgbuilds["$2"]="$4"
        shift 4
    done
    sm_hold
    sm_sudo
    # Behind the password, as a check left at its question ends without its traps.
    if [ "${#sm_pins[@]}" -gt 0 ]; then pin; fi
    sm_commands
    "op_${name//-/_}" "$@"
}

# Whether tools prompt, as with verbose output. Else a script spares each prompt
# with the tool's flag: `if asks; then yes=(); else yes=(--noconfirm); fi`.
asks() {
    [ "${SM_TERMINAL:-}" = on ]
}

# How a run takes its run_lock: shared, so runs never wait for each other, unless
# the script says otherwise.
sm_lock=(--shared)

# A closed terminal stops no run: sudo passes pacman no hangup. A run that
# elevates, named by $SM_RUN, holds its run_lock, and where logind answers
# shutdown and sleep off, each through a process that ends with the script.
sm_hold() {
    local lock held
    trap '' HUP
    if [ -z "${SM_RUN:-}" ]; then return 0; fi
    if lock="$(run_lock)"; then
        exec {held}>>"$lock"
        # flock ends with 1 when the time runs out.
        flock "${sm_lock[@]}" "$held" || {
            allow 1
            sm_taken=1
        }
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
# each minute while this shell lives. After a wrong one the same sudo gets the
# next the person types, since a prompt left without one counts towards the lock
# of pam_faillock too. Its question ends the line, so the program counts them
# against the passwords handed in. `last` on fd 3 says that no other password is
# needed, or none helps, `refused` that sudo took none. sudo then asks on the
# terminal, but a locked account ends the run.
sm_sudo() {
    if [ "${SM_PASSWORD:-}" != on ]; then return 0; fi
    unset SM_PASSWORD
    if locked; then printf 'last\n' >&3; fi
    if ! sudo --stdin --prompt="${SUDO_PROMPT:-}"$'\n' --validate <&4; then
        printf 'refused\n' >&3
        if locked; then
            echo 'account locked by pam_faillock' >&2
            exit 1
        fi
    else
        printf 'last\n' >&3
        if [ -n "${SM_PROGRAM:-}" ]; then
            "$SM_PROGRAM" sudo-renew "$$" 60 "${BASH_SOURCE[0]%/*}/system.sh" \
                <&5 >/dev/null 2>&1 3>&- 4<&- 5<&- &
        fi
    fi
    exec 4<&- 5<&-
    # makepkg else runs pacman through `sudo -k`, which asks each time.
    export PACMAN_AUTH=sudo
}

# Whether another run kept the lock this one asked for.
taken() {
    [ -n "${sm_taken:-}" ]
}

# Whether pam_faillock turns the user away whatever the password is. sudo keeps that
# to itself, the attempts that count tell it, until `unlock_time` after the last. A
# `deny` of 0 locks nobody, an `unlock_time` of 0 for good. A sudo without
# pam_faillock still takes the password, so only a refusal makes it an error.
locked() {
    local attempts deny unlock last
    attempts="$(faillock --user "$(id -un)" 2>/dev/null | grep ' V$' | sort)" || return 1
    deny="$(faillock_setting deny 3)"
    unlock="$(faillock_setting unlock_time 600)"
    if [ "$deny" -eq 0 ] || [ "$(grep -c '' <<<"$attempts")" -lt "$deny" ]; then return 1; fi
    if [ "$unlock" -eq 0 ]; then return 0; fi
    last="${attempts##*$'\n'}"
    last="$(date --date="${last:0:19}" +%s)"
    [ "$((last + unlock))" -ge "$EPOCHSECONDS" ]
}

# A number pam_faillock is set to, else its default. PAM's own goes before the one
# of faillock.conf, and `never` is 0.
faillock_setting() {
    local value
    value="$(sed -n "s/^[^#]*\<$1[[:space:]]*=[[:space:]]*\([0-9]\+\|never\).*/\1/p" \
        /etc/security/faillock.conf /etc/pam.d/system-auth /etc/pam.d/sudo 2>/dev/null)" || true
    value="${value##*$'\n'}"
    if [ "$value" = never ]; then value=0; fi
    echo "${value:-$2}"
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

# Every request leaving the machine but a clone, bound to https, redirects included.
fetch() {
    curl --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL --connect-timeout 10 --max-time 60 "$@"
}

# The files of an AUR package as git stores them, in a folder of $work named after its
# base: of the commit given, else of the last. Neither its .gitattributes nor this
# user's git config hides or changes one, as they would in the archive cgit packs or in
# a plain clone. What git leaves running at the time limit gets no file of the script
# to hold open.
clone() {
    timeout --foreground 60 env GIT_ALLOW_PROTOCOL=https GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0 \
        git --attr-source="$(git -C "$work" hash-object -t tree /dev/null)" \
        -c core.attributesFile=/dev/null -c advice.detachedHead=false \
        clone --quiet --depth 1 --revision "${2:-HEAD}" \
        "https://aur.archlinux.org/$1.git" "${work}/$1" </dev/null >"${work}/.clone" 2>&1 3>&- 6>&- || {
        cat "${work}/.clone" >&2
        return 1
    }
}

# The AUR helper chosen in the settings, empty for none.
aur() {
    "$SM_AUR" "$@"
}

# Lays out what was reviewed for data/lib-makepkg.sh, as $SM_PINS.
pin() {
    local base
    scratch
    install -m 755 -- "${BASH_SOURCE[0]%/*}/data/lib-makepkg.sh" "${work}/makepkg"
    export SM_PINS="${work}/pins"
    mkdir "$SM_PINS"
    for base in "${!sm_pins[@]}"; do
        mkdir -p "${SM_PINS}/${base}"
        printf '%s' "${sm_pins[$base]}" >"${SM_PINS}/${base}/commit"
        if [ -n "${sm_pkgbuilds[$base]}" ]; then
            install -m 644 -T -- "${sm_pkgbuilds[$base]}" "${SM_PINS}/${base}/PKGBUILD"
        fi
    done
}

# Whether the helper came to a package nobody reviewed.
unreviewed() {
    [ -n "${SM_PINS:-}" ] && [ -e "${SM_PINS}/.unreviewed" ]
}

# The helper on AUR packages, without its own review: the interface shows them
# before. After that it builds through data/lib-makepkg.sh, and loads anew, as its
# copy of the same version may be of another commit. In verbose output the person
# answers its menus on the terminal, which the runtime shows from the line
# `terminal on` on fd 3 until `terminal off`.
aur_sync() {
    local status=0 reload
    local -a options
    case "$SM_AUR" in
    paru) options=(--skipreview) reload=--redownload=all ;;
    yay) options=(--answerclean None --answerdiff None --answeredit None) reload=--redownloadall ;;
    esac
    if [ -n "${SM_PINS:-}" ]; then options+=(--makepkg "${work}/makepkg" "$reload"); fi
    if ! asks; then
        aur "${options[@]}" "$@"
        return
    fi
    printf 'terminal\ton\n' >&3
    aur "${options[@]}" "$@" || status=$?
    printf 'terminal\toff\n' >&3
    return "$status"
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
