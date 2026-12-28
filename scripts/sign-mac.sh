#!/bin/sh
# Signs dist/mac with a Developer ID, has Apple notarize it and staples the ticket to the application.
# Run after build-mac.sh. See docs/signing.md for the variables:
#   APPLE_CERTIFICATE (base64 of the .p12), APPLE_CERTIFICATE_PASSWORD,
#   APPLE_API_KEY (text of the .p8), APPLE_API_KEY_ID, APPLE_API_ISSUER_ID
set -eu
cd "$(dirname "$0")/.."
: "${APPLE_CERTIFICATE:?}" "${APPLE_CERTIFICATE_PASSWORD:?}" "${APPLE_API_KEY:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_ISSUER_ID:?}"
app="dist/mac/Hortobagy Commander.app"

umask 077
tmp=$(mktemp -d)
keychain="$tmp/signing.keychain-db"
trap 'security delete-keychain "$keychain" 2> /dev/null || true; rm -rf "$tmp"' EXIT

printf %s "$APPLE_CERTIFICATE" | base64 -D > "$tmp/certificate.p12"
printf '%s\n' "$APPLE_API_KEY" > "$tmp/key.p8"
password=$(uuidgen)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -t 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$tmp/certificate.p12" -k "$keychain" -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" > /dev/null
# codesign builds the certificate chain only from keychains in the search list. This replaces the list on the build machine.
security list-keychains -d user -s "$keychain" login.keychain-db
identity=$(security find-identity -v -p codesigning "$keychain" | awk '/Developer ID Application/ { print $2; exit }')
[ -n "$identity" ] || { echo "No valid Developer ID Application certificate in APPLE_CERTIFICATE" >&2; exit 1; }

# Notarization requires the hardened runtime and a timestamp.
for f in dist/mac/hc "$app"; do
    codesign --force --options runtime --timestamp --sign "$identity" --keychain "$keychain" "$f"
    codesign --verify --strict --verbose=2 "$f"
done

ditto -c -k dist/mac "$tmp/notarize.zip"
xcrun notarytool submit "$tmp/notarize.zip" --key "$tmp/key.p8" --key-id "$APPLE_API_KEY_ID" \
    --issuer "$APPLE_API_ISSUER_ID" --wait --timeout 30m --output-format json > "$tmp/result.json" || true
cat "$tmp/result.json"
if [ "$(plutil -extract status raw "$tmp/result.json" || true)" != Accepted ]; then
    id=$(plutil -extract id raw "$tmp/result.json") && xcrun notarytool log "$id" --key "$tmp/key.p8" \
        --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID" >&2 || true
    echo "Apple did not accept the programs" >&2
    exit 1
fi

# A ticket can't be stapled to a bare program: macOS looks up the one of hc online.
xcrun stapler staple "$app"
spctl --assess --type execute --verbose=2 "$app"
