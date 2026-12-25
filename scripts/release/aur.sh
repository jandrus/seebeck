#!/usr/bin/env bash
# Makes the AUR packages from a published release, with its checksums.
#   aur.sh FOLDER          writes them, to look at or to build
#   aur.sh FOLDER push     also publishes them
# Run it on Arch Linux after the release is on GitHub. Needs pacman-contrib. To push, an AUR
# account needs your SSH key. The commits get the name and address this repository uses.
set -euo pipefail
usage() { sed -n '2,6s/^# \{0,1\}//p' "$0" >&2; exit 2; }
if [ $# -lt 1 ] || [ "${2:-push}" != push ]; then usage; fi
OUT="$(realpath -m "$1")" PUSH="${2:-}"
AUR="${SEEBECK_AUR_URL:-ssh://aur@aur.archlinux.org}"
cd "$(dirname "$0")/../.."
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
AUTHOR=(-c "user.name=$(git config user.name)" -c "user.email=$(git config user.email)")

for name in seebeck seebeck-node-bin seebeck-monitor-bin; do
  mkdir -p "$OUT/$name"
  cp -L "packaging/aur/$name/"{PKGBUILD,*.install} "$OUT/$name/"
  (
    cd "$OUT/$name"
    sed -i "s/^pkgver=.*/pkgver=$VERSION/; /^# Before publishing/d" PKGBUILD
    updpkgsums
    makepkg --printsrcinfo > .SRCINFO
    printf '*\n!.gitignore\n!.SRCINFO\n!PKGBUILD\n!*.install\n' > .gitignore
    [ -n "$PUSH" ] || exit 0

    [ -d .git ] || { git init -q -b master; git remote add origin "$AUR/$name.git"; }
    git fetch -q origin
    if git rev-parse -q --verify origin/master >/dev/null; then git reset -q origin/master; fi
    git add -A
    if git diff --cached --quiet; then echo "$name is already published"; exit 0; fi
    git "${AUTHOR[@]}" commit -q -m "$VERSION-$(sed -n 's/^pkgrel=//p' PKGBUILD)"
    git push -q origin master
    echo "$name $VERSION is published"
  )
done
