#!/usr/bin/env bash
# makepkg as an AUR helper runs it after a review. Before its first run on a
# package, the helper's copy goes to the commit that was shown, with the PKGBUILD
# the person edited. Any other package is refused, also one the helper still has
# from an earlier build.
set -euo pipefail

pin="${SM_PINS}/${PWD##*/}"
if [ ! -e "$pin" ]; then
    touch "${SM_PINS}/.unreviewed"
    echo "${PWD##*/}: not reviewed" >&2
    exit 1
fi
if [ ! -e "${pin}/ready" ]; then
    (
        # Without this user's git settings, as lib.sh clones what is shown.
        export GIT_CONFIG_GLOBAL=/dev/null
        git reset --quiet --hard "$(<"${pin}/commit")"
        # Again without the index, which takes the files for written, and as they were
        # shown: with the attributes of an empty tree, not of any .gitattributes.
        git read-tree --empty
        git --attr-source="$(git hash-object -t tree /dev/null)" -c core.attributesFile=/dev/null \
            reset --quiet --hard
    )
    if [ -e "${pin}/PKGBUILD" ]; then
        cp "${pin}/PKGBUILD" PKGBUILD
        # The helper installs what the AUR names. What only the edit needs comes here,
        # also where this version is built already.
        makepkg --force --syncdeps --verifysource --noconfirm >&2
    fi
    touch "${pin}/ready"
fi
# A helper installs what it finds under these names unbuilt, whatever commit it is from.
if [[ " $* " == *" --packagelist "* ]] && [ ! -e "${pin}/listed" ]; then
    makepkg "$@" | xargs -rd '\n' rm -f --
    touch "${pin}/listed"
fi
exec makepkg "$@"
