# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

op_state() {
    local hostname version
    hostname="$(</proc/sys/kernel/hostname)"
    printf 'hostname\t%s\n' "$hostname"
    printf 'kernel\t%s\n' "$(uname -r)"
    # The boot in seconds since the epoch, as the kernel counts it.
    awk '$1 == "btime" { printf "booted\t%s\n", $2 }' /proc/stat
    version="$(pacman -Q pacman)"
    printf 'pacman\t%s\n' "${version#* }"
    # The desktop of the session it runs in. GNOME also tells its version.
    if [ -n "${XDG_CURRENT_DESKTOP:-}" ]; then
        if [ "$XDG_CURRENT_DESKTOP" = GNOME ] && command -v gnome-shell >/dev/null; then
            version="$(gnome-shell --version)"
            printf 'desktop\tGNOME %s\n' "${version##* }"
        else
            printf 'desktop\t%s\n' "${XDG_CURRENT_DESKTOP//:/, }"
        fi
    fi
    if [ -n "${XDG_SESSION_TYPE:-}" ]; then printf 'session\t%s\n' "$XDG_SESSION_TYPE"; fi
    # An updated kernel removes the running one's modules: nothing new loads until a restart.
    # Where no kernel is installed, as in a container, the running one is not this system's.
    if [ -d "/usr/lib/modules/$(uname -r)" ] || ! compgen -G '/usr/lib/modules/*/pkgbase' >/dev/null; then
        printf 'reboot\tno\n'
    else
        printf 'reboot\tyes\n'
    fi
}

# Whether sudo goes without the password, or proves the one lib.sh hands sudo
# before. Without a prompt PAM is not asked, so nothing counts towards the lock
# of pam_faillock, as a prompt left unanswered does.
op_validate() {
    if sudo --non-interactive --validate 2>/dev/null; then return 0; fi
    if locked; then exit 11; fi
    exit 10
}

# Renews sudo's time stamp for a run, the password on stdin where sudo needs it.
op_renew() {
    sudo --stdin --prompt= --validate
}

op_reboot() {
    systemctl reboot
}

# The errors of this boot, newest last, the system journal readable for wheel.
# Without --all a message over 4 KiB, such as a stack trace, comes as null.
op_errors() {
    journalctl --boot --priority=3 --lines=500 --output=json --all --no-pager
}

operation "$@"
