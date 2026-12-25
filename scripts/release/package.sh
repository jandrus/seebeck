#!/usr/bin/env bash
# Packs programs that are already built into an archive and a .deb file for each service.
#   package.sh x86_64|aarch64 FOLDER
# Needs nfpm. The programs are taken from target/<processor>-unknown-linux-gnu/release.
set -euo pipefail
cd "$(dirname "$0")/../.."

case "${1:-}" in
  x86_64) DEB_ARCH=amd64 ;;
  aarch64) DEB_ARCH=arm64 ;;
  *) sed -n '2,4s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac
OUT="${2:?the folder for the packages}"
BIN="target/$1-unknown-linux-gnu/release"
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)"
mkdir -p "$OUT"

archive() { # name, then the files, each at the top of the archive
  local name=$1 file; shift
  local -a parts=()
  for file in "$@" LICENSE NOTICE THIRD-PARTY-NOTICES; do
    parts+=(-C "$PWD/$(dirname "$file")" "$(basename "$file")")
  done
  tar -czf "$OUT/$name.tar.gz" --owner=0 --group=0 --numeric-owner "${parts[@]}"
}
deb() { # package, program
  VERSION="$VERSION" ARCH="$DEB_ARCH" BIN_PATH="$BIN/$2" \
    nfpm package -f "packaging/nfpm/$1.yaml" -p deb -t "$OUT"
}

archive "seebeck-node-$VERSION-$1-linux-gnu" "$BIN/seebeck-node" packaging/config/node.toml \
  packaging/systemd/seebeck-node.service packaging/sysusers/seebeck-node.conf
archive "seebeck-monitor-$VERSION-$1-linux-gnu" "$BIN/seebeck" packaging/config/monitor.toml \
  packaging/systemd/seebeck-monitor.service packaging/sysusers/seebeck-monitor.conf \
  packaging/tmpfiles/seebeck.conf skills/seebeck/SKILL.md
deb seebeck-node seebeck-node
deb seebeck-monitor seebeck
