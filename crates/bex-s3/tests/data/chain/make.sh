#!/bin/bash
# The certificates of tests/issuers.rs. For tests only: the keys are no secrets. Run it here to make new ones when they
# are too old. (macOS takes no server's certificate that is valid for longer than 825 days.)
set -euo pipefail
cd "$(dirname "$0")"
W=http://127.0.0.1:47816
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
key() { openssl genrsa -out "$work/$1.key" 2048 2>/dev/null; }
root() { key "$1"; openssl req -x509 -new -key "$work/$1.key" -sha256 -days 820 -subj "/O=Bex tests/CN=$2" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" -out "$work/$1.crt"; }
sign() { # name, common name, issuer, the addresses of the issuer's certificate, what it is for
  key "$1"
  printf '%s\nsubjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid\n%s\n' "$5" "${4:+authorityInfoAccess=$4}" > "$work/ext"
  openssl req -new -key "$work/$1.key" -subj "/O=Bex tests/CN=$2" -out "$work/csr"
  openssl x509 -req -in "$work/csr" -CA "$work/$3.crt" -CAkey "$work/$3.key" -sha256 -days 820 -extfile "$work/ext" \
    -out "$work/$1.crt" 2>/dev/null; }
at() { local all=; for one in "$@"; do all="$all${all:+,}caIssuers;URI:$one"; done; echo "$all"; }
CA=$'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign'
LEAF=$'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1'
root root "Fetch Root"
sign policy "Fetch Policy" root "$(at $W/root.cer)" "$CA"
sign issuing "Fetch Issuing" policy "$(at $W/policy.cer)" "$CA"
# The next one up is at a server with another name.
sign further "Fetch Further" policy "$(at http://localhost:47816/policy.cer)" "$CA"
root impostor "Fetch Issuing"                      # has the right name, and another key
sign near "near" issuing "$(at $W/issuing.cer)" "$LEAF"
sign far "far" further "$(at $W/further.cer)" "$LEAF"
sign kinds "kinds" issuing "$(at 'ldap:///CN=x' 'file://127.0.0.1/share/issuing.cer' 'https://127.0.0.1:47816/issuing.cer' 'http://user:word@127.0.0.1:47816/issuing.cer')" "$LEAF"
sign nowhere "nowhere" issuing "" "$LEAF"
for n in root policy issuing further impostor; do openssl x509 -in "$work/$n.crt" -outform DER -out "$n.cer"; done
for n in near far kinds nowhere; do
  cp "$work/$n.crt" "$n.pem"; openssl pkcs8 -topk8 -nocrypt -in "$work/$n.key" -out "$n.key"; done
cat "$work/issuing.crt" "$work/policy.crt" > "$work/both"
openssl crl2pkcs7 -nocrl -certfile "$work/both" -outform DER -out both.p7b
cp "$work/issuing.crt" issuing.pem
cp "$work/root.crt" root.pem
