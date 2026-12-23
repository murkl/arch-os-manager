# shellcheck shell=bash source=lib.sh
. "${BASH_SOURCE[0]%/*}/lib.sh" || exit 1

# The AUR's own interface, without a helper. https://wiki.archlinux.org/title/Aurweb_RPC_interface
rpc=https://aur.archlinux.org/rpc/

# Three lists, joined by the runtime: every package with its version, the
# explicit ones and the foreign ones. pacman ends with 1 when a list is empty.
# The foreign ones take longest and are asked beside the others.
op_installed() {
    local foreign
    scratch
    pacman -Qqm >"${work}/foreign" 3>&- &
    foreign=$!
    pacman -Q | sed 's/^/pkg\t/; s/ /\t/'
    pacman -Qqe | sed 's/^/explicit\t/' || allow 1
    wait "$foreign" || allow 1
    sed 's/^/foreign\t/' "${work}/foreign"
}

# A regular expression, escaped by the caller. pacman ends with 1 when nothing matches.
op_search() {
    pacman -Ss -- "$1" || allow 1
}

op_aur_search() {
    fetch -G --data-urlencode v=5 --data-urlencode type=search --data-urlencode by=name-desc \
        --data-urlencode "arg=$1" "$rpc" || exit 10
    echo
}

# A hundred names per request keep the address below the server's length limit.
op_aur_info() {
    local args package
    while [ $# -gt 0 ]; do
        args=(-G --data-urlencode v=5 --data-urlencode type=info)
        for package in "${@:1:100}"; do args+=(--data-urlencode "arg[]=$package"); done
        shift $(($# < 100 ? $# : 100))
        fetch "${args[@]}" "$rpc" || exit 10
        echo
    done
}

# sync <repo/name> reads a repository, local <name> the installed package. For a
# name pacman -Q also answers with a package that provides it, which is another.
op_info() {
    case "$1" in
    sync) pacman -Si -- "$2" || exit 11 ;;
    local)
        [ "$(pacman -Qq -- "$2" 2>/dev/null)" = "$2" ] || exit 11
        pacman -Qi -- "$2" || exit 11
        ;;
    esac
}

# Every version of a package at hand, newest first: the version, `cache` or
# `archive`, and where it lies. The Arch Linux Archive keeps every build of the
# official repositories. Out of reach, it is named as failed and the cache still
# counts.
op_versions() {
    local name="$1" dir file url page code href status=0
    local -A versions=()
    while read -r dir; do
        for file in "${dir%/}/$name"-*.pkg.tar.*; do
            if [[ $file != *.sig ]]; then version cache "$file"; fi
        done
    done < <(pacman-conf CacheDir)

    # Not found means the package was never in an official repository. Any other
    # status of the server leaves the archive out of reach.
    url="https://archive.archlinux.org/packages/${name:0:1}/${name}/"
    page="$(fetch --write-out '\n%{http_code}' "$url")" || status=$?
    code="${page##*$'\n'}"
    case "$status:$code" in
    0:*)
        while read -r href; do
            href="${href#href=\"}"
            version archive "${url}${href%\"}"
        done < <(grep -o 'href="[^"]*\.pkg\.tar\.[a-z]*"' <<<"$page" || allow 1)
        ;;
    22:404) ;;
    *) printf 'failed\tarchive\n' ;;
    esac
    if [ "${#versions[@]}" -gt 0 ]; then
        printf '%s\n' "${versions[@]}" | pacsort --reverse --separator $'\t' --key 1
    fi
}

# Notes a package file in `versions` under its version, the first place of each.
# Another package whose name starts the same has a dash too many.
version() {
    local file="${2##*/}" version
    # The archive escapes `:` and `+` in its addresses.
    printf -v file '%b' "${file//'%'/\\x}"
    version="${file%.pkg.tar.*}"
    version="${version%-*}"
    version="${version#"$name"-}"
    if [[ $version == *-*-* || $version != *-* || -n ${versions[$version]:-} ]]; then return 0; fi
    versions[$version]="$version"$'\t'"$1"$'\t'"$2"
}

# Of the dependencies given, those neither installed nor in a repository, both
# with what provides them. pacman -T ends with 127 when one is missing.
op_unmet() {
    local dep
    pacman -T -- "$@" | while read -r dep; do
        pacman -Sddp --noconfirm --print-format %n -- "$dep" </dev/null >/dev/null 2>&1 || printf '%s\n' "$dep"
    done || allow 127
}

# Every file an AUR build runs or installs: `commit` with the one they are from,
# which git writes at the top of the snapshot, then the PKGBUILD first `file` with
# its name, and its lines behind a tab, or `binary`.
op_pkgbuild() {
    local file commit
    scratch
    fetch "https://aur.archlinux.org/cgit/aur.git/snapshot/$1.tar.gz" >"${work}/aur.tar.gz" || exit 10
    gunzip "${work}/aur.tar.gz"
    commit="$(grep -aom 1 ' comment=[0-9a-f]\{40\}$' "${work}/aur.tar")"
    printf 'commit\t%s\n' "${commit#*=}"
    tar -xf "${work}/aur.tar" -C "$work"
    cd "${work}/$1"
    while IFS= read -r -d '' file; do
        printf 'file\t%s\n' "$file"
        if [ ! -s "$file" ] || grep -Iq '' -- "$file"; then
            awk '{ print "\t" $0 }' <"$file"
        else
            echo binary
        fi
    done < <(
        printf 'PKGBUILD\0'
        find . -type f ! -path ./PKGBUILD ! -path ./.SRCINFO -printf '%P\0' | sort -z
    )
}

# repo or aur, then the packages. An AUR package is named with its source, as a
# helper takes a repository package that provides the same name first.
op_install() {
    local source="$1"
    shift
    if behind; then exit 13; fi
    case "$source" in
    repo) sudo pacman -S --needed -- "$@" ;;
    aur)
        if building; then exit 14; fi
        aur_install "$@"
        ;;
    esac
}

aur_install() {
    local status=0
    aur_sync -S -- "${@/#/aur/}" || status=$?
    if unreviewed; then exit 15; fi
    return "$status"
}

# With the dependencies nothing else needs and without saving the configuration.
op_remove() {
    sudo pacman -Rns -- "$@"
}

# repo:<repo/name>, aur:<name> and remove:<name>. Installed first, so a package
# that replaces another takes it out in its own transaction or provides what
# depends on it.
op_change() {
    local arg name installed
    local -a repo=() from_aur=() remove=() left=()
    for arg; do
        case "$arg" in
        repo:*) repo+=("${arg#repo:}") ;;
        aur:*) from_aur+=("${arg#aur:}") ;;
        remove:*) remove+=("${arg#remove:}") ;;
        esac
    done
    if [ $((${#repo[@]} + ${#from_aur[@]})) -gt 0 ] && behind; then exit 13; fi
    if [ "${#from_aur[@]}" -gt 0 ] && building; then exit 14; fi
    if [ "${#repo[@]}" -gt 0 ]; then sudo pacman -S --needed -- "${repo[@]}"; fi
    if [ "${#from_aur[@]}" -gt 0 ]; then aur_install "${from_aur[@]}"; fi
    # What the installs replaced is gone. pacman -Q would still find its name in
    # what provides it, pacman -R would not.
    installed="$(pacman -Qq)"
    for name in "${remove[@]}"; do
        if grep -qFx -- "$name" <<<"$installed"; then left+=("$name"); fi
    done
    if [ "${#left[@]}" -gt 0 ]; then sudo pacman -Rns -- "${left[@]}"; fi
}

op_downgrade() {
    offered "$1"
    sudo pacman -U -- "$1"
}

# Only what the page offers reaches pacman: a file of its cache or an address in the Arch
# Linux Archive. As Arch configures it, pacman takes any local file without a signature.
offered() {
    local dir
    if [[ $1 == https://archive.archlinux.org/packages/* ]]; then return; fi
    while read -r dir; do
        if [ "${1%/*}" = "${dir%/}" ]; then return; fi
    done < <(pacman-conf CacheDir)
    false
}

operation "$@"
