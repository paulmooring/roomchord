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
# S1 keeps the original self-signed leaf mode. S2 can use separate local
# CAs for ordinary WSS certificate validation while retaining the WT leaf pin.
if [ "${1:-}" = "--ca" ]; then
    for name in localhost wrong; do
        "$openssl_bin" req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
            -nodes -days 7 -subj "/CN=Roomchord S2 $name test CA" \
            -addext 'basicConstraints=critical,CA:TRUE,pathlen:0' \
            -addext 'keyUsage=critical,keyCertSign,cRLSign' \
            -addext 'nameConstraints=critical,permitted;DNS:localhost,permitted;IP:127.0.0.1/255.255.255.255' \
            -keyout "certs/$name-ca.key" -out "certs/$name-ca.pem"
        "$openssl_bin" req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
            -nodes -config certs/openssl.cnf -keyout "certs/$name.raw" -out "certs/$name.csr"
        "$openssl_bin" x509 -req -in "certs/$name.csr" -CA "certs/$name-ca.pem" \
            -CAkey "certs/$name-ca.key" -CAcreateserial -days 7 \
            -extfile certs/openssl.cnf -extensions leaf -out "certs/$name.pem"
        "$openssl_bin" pkcs8 -topk8 -nocrypt -in "certs/$name.raw" -out "certs/$name.key"
        # Discard the one-use signing key before installing any trust.
        rm "certs/$name.raw" "certs/$name.csr" "certs/$name-ca.srl" "certs/$name-ca.key"
    done
    exit 0
fi
for name in localhost wrong; do
    "$openssl_bin" req -new -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
        -nodes -days 7 -config certs/openssl.cnf \
        -keyout "certs/$name.raw" -out "certs/$name.pem"
    "$openssl_bin" pkcs8 -topk8 -nocrypt -in "certs/$name.raw" -out "certs/$name.key"
    rm "certs/$name.raw"
done
