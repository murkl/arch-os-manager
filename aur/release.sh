#!/usr/bin/env bash
# The AUR package of the PKGBUILD beside this script, built and pushed by the
# release. Runs as root in its container.
#
#   aur/release.sh build <version> <folder>
#   aur/release.sh push <folder>     with AUR_SSH_KEY
set -euo pipefail

name=arch-os-manager
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# aur/PKGBUILD stamped for the tag's source tarball, its .SRCINFO, and the
# package with the program out of it. makepkg refuses root, and the build runs
# the code of every crate, so it works on a copy: what is pushed with the key
# stays out of its reach.
build() {
    local version="$1" out="$2" tarball sum
    local -a needed
    mkdir -p "$out"
    tarball="${name}-${version}.tar.gz"
    curl --proto '=https' --proto-redir '=https' -fsSL -o "${work}/${tarball}" \
        "https://github.com/murkl/${name}/archive/refs/tags/${version}.tar.gz"
    sum="$(sha256sum "${work}/${tarball}")"
    sed -e "s/{{VERSION}}/${version}/" -e "s/{{SHA256}}/${sum%% *}/" aur/PKGBUILD >"${out}/PKGBUILD"
    cp "${out}/PKGBUILD" "$work"
    useradd --create-home builder
    chown -R builder "$work"
    runuser -u builder -- makepkg --dir "$work" --printsrcinfo >"${out}/.SRCINFO"
    # makepkg builds only where its dependencies are, which a helper installs first.
    mapfile -t needed < <(sed -n 's/^\t\(make\)\?depends = //p' "${out}/.SRCINFO")
    pacman -S --needed --noconfirm -- "${needed[@]}"
    runuser -u builder -- env HOME=/home/builder makepkg --dir "$work" --noconfirm
    bsdtar -xOf "$work/${name}-${version}"-*-x86_64.pkg.tar.zst usr/bin/system-manager \
        >"${out}/system-manager-${version}-x86_64"
}

# A built folder in place of what the AUR has. The host key is the one whose
# fingerprint https://aur.archlinux.org names.
push() {
    local out version
    out="$(realpath "$1")"
    version="$(sed -n 's/^\tpkgver = //p' "${out}/.SRCINFO")"
    (umask 077 && printf '%s\n' "$AUR_SSH_KEY" >"${work}/key")
    echo 'aur.archlinux.org ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEuBKrPzbawxA/k2g6NcyV5jmqwJ2s+zpgZGZ7tpLIcN' >"${work}/known_hosts"
    export GIT_SSH_COMMAND="ssh -i ${work}/key -o IdentitiesOnly=yes -o UserKnownHostsFile=${work}/known_hosts -o StrictHostKeyChecking=yes"
    git clone --quiet "ssh://aur@aur.archlinux.org/${name}.git" "${work}/repo"
    cd "${work}/repo"
    # What is there goes first, so a file the release no longer has goes with it.
    git rm -q -r --ignore-unmatch -- .
    cp "${out}/PKGBUILD" "${out}/.SRCINFO" .
    git add -A
    if git diff --cached --quiet; then
        echo "aur: ${name} ${version} is there already"
        return
    fi
    git -c user.name=murkl -c user.email=murkl@users.noreply.github.com commit --quiet -m "$version"
    git push --quiet origin HEAD:master
}

"$@"
