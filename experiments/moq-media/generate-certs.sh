#!/bin/sh
set -eu
cd "$(dirname "$0")"
umask 077
openssl_bin=${OPENSSL:-openssl}
case $("$openssl_bin" version) in
    "OpenSSL 3."*) ;;
    *) echo "Set OPENSSL to an OpenSSL 3 executable (LibreSSL keys failed in the pinned relay)." >&2; exit 1 ;;
esac
mkdir -p certs
# Use ECDSA and a short validity period for Chromium's WebTransport leaf pin.
cat > certs/openssl.cnf <<'CONFIG'
[req]
distinguished_name = dn
x509_extensions = leaf
prompt = no
[dn]
CN = localhost
[leaf]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost,IP:127.0.0.1
CONFIG
for name in localhost wrong; do
    "$openssl_bin" req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
        -nodes -days 7 -config certs/openssl.cnf \
        -keyout "certs/$name.raw" -out "certs/$name.pem"
    "$openssl_bin" pkcs8 -topk8 -nocrypt -in "certs/$name.raw" -out "certs/$name.key"
    rm "certs/$name.raw"
done
