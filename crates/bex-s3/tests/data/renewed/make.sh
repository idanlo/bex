#!/bin/bash
# The certificates of tests/decides.rs: one server through the years. For tests only: the keys are no secrets. Run it here
# to make new ones when they are too old. (macOS takes no server's certificate that is valid for longer than 825 days.)
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
key() { openssl genrsa -out "$work/$1.key" 2048 2>/dev/null; }
root() { key "$1"; openssl req -x509 -new -key "$work/$1.key" -sha256 -days 820 -subj "/O=Bex tests/CN=$2" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out "$work/$1.crt"; }
leaf() { # file, issuer, names, more for openssl
  local file=$1 issuer=$2 names=$3; shift 3
  key "$file"
  printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' "$names" > "$work/ext"
  openssl req -new -key "$work/$file.key" -subj "/O=Bex tests/CN=server" -out "$work/csr"
  openssl x509 -req -in "$work/csr" -CA "$work/$issuer.crt" -CAkey "$work/$issuer.key" -sha256 -extfile "$work/ext" \
    -out "$work/$file.crt" "$@" 2>/dev/null
  cat "$work/$file.crt" "$work/$issuer.crt" > "$file.pem"; cp "$work/$file.crt" "$file.alone.pem"
  openssl pkcs8 -topk8 -nocrypt -in "$work/$file.key" -out "$file.key"; }
SAME=DNS:localhost,IP:127.0.0.1
root company "Company CA"
root impostor "Company CA"                       # the same name, and another key
leaf first company $SAME -days 820
leaf second company $SAME -days 820
leaf stolen impostor $SAME -days 820             # what somebody in between can make
cat stolen.alone.pem "$work/company.crt" > stolen.with-the-real-one.pem
leaf wider company $SAME,DNS:other -days 820     # another server of the company
leaf old company $SAME -not_before 20250101000000Z -not_after 20250201000000Z
