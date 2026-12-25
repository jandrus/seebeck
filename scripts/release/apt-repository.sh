#!/usr/bin/env bash
# Makes a signed APT repository, which any web server can offer as plain files.
#   apt-repository.sh FOLDER ADDRESS DEB...
# ADDRESS is where the folder will be reachable. Needs reprepro, and gpg with one secret key.
set -euo pipefail
[ $# -ge 3 ] || { sed -n '2,4s/^# \{0,1\}//p' "$0" >&2; exit 2; }
OUT=$1 ADDRESS=$2; shift 2

KEY="$(gpg --list-secret-keys --with-colons | awk -F: '/^fpr/ { print $10; exit }')"
[ -n "$KEY" ] || { echo "error: gpg has no secret key to sign with" >&2; exit 1; }

mkdir -p "$OUT/conf"
cat > "$OUT/conf/distributions" <<EOF
Origin: Seebeck
Label: Seebeck
Suite: stable
Codename: stable
Architectures: amd64 arm64
Components: main
Description: Seebeck for Debian and Ubuntu
SignWith: $KEY
EOF
reprepro -b "$OUT" includedeb stable "$@"
rm -r "$OUT/conf" "$OUT/db" # only reprepro needs these

gpg --export "$KEY" > "$OUT/seebeck-archive-keyring.gpg"
# Everything apt needs in one file: where the packages are, and the key that signs them.
{
  printf 'Types: deb\nURIs: %s\nSuites: stable\nComponents: main\nSigned-By:\n' "$ADDRESS"
  gpg --armor --export "$KEY" | sed 's/^$/./; s/^/ /'
} > "$OUT/seebeck.sources"
