#!/usr/bin/env bash
# Signs the app for phones: sign.sh BUILT.apk SIGNED.apk
#
# ANDROID_KEY has the key as a PKCS #12 file in Base64, and ANDROID_KEY_PASSWORD its password, both
# from `release-key.ps1`. Android refuses an update that another key has signed. So this fails unless
# it's the one with ANDROID_KEY_FINGERPRINT, the SHA-256 of its certificate.
set -euo pipefail

built=$1
signed=$2
tools=$(find "$ANDROID_HOME/build-tools" -mindepth 1 -maxdepth 1 -type d | sort --version-sort | tail -n 1)

folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
umask 077
# If Windows uses UTF-8 everywhere, Windows PowerShell puts these bytes before whatever it sends to a
# program. The first key has come to GitHub like that.
mark=$'\xef\xbb\xbf'
ANDROID_KEY=${ANDROID_KEY#"$mark"}
export ANDROID_KEY_PASSWORD=${ANDROID_KEY_PASSWORD#"$mark"}
base64 --decode <<< "$ANDROID_KEY" > "$folder/key.p12"

# The signature of the tests goes away with that.
"$tools/apksigner" sign --ks "$folder/key.p12" --ks-type PKCS12 --ks-key-alias release \
  --ks-pass env:ANDROID_KEY_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
  --v4-signing-enabled false --out "$signed" "$built"

"$tools/zipalign" -c -P 16 4 "$signed"
by=$("$tools/apksigner" verify --print-certs "$signed" \
  | sed -n 's/.*certificate SHA-256 digest: \([0-9a-f]*\)$/\1/p' | sort --unique)
if [ "$by" != "$ANDROID_KEY_FINGERPRINT" ]; then
  echo "::error::This is another key than the one of all other releases: $by"
  rm -f "$signed"
  exit 1
fi
echo "Signed by $by"
