#!/bin/bash
# Builds the client and installs it as a Mac app, or updates the installed one.
# Usage: ./install.sh [folder for the app, /Applications by default]
set -euo pipefail
cd "$(dirname "$0")"

name="Vellkite"
# The ID and the signing folder keep the app's first name, so macOS keeps its permissions.
id="io.github.nogai-nikita.omo-client-gpui"
program="vellkite"
app="${1:-/Applications}/$name.app"
old="${1:-/Applications}/omo client.app"
signing="$HOME/Library/Application Support/omo-client-gpui/signing"

# Homebrew uses /opt/homebrew on Apple silicon and /usr/local on Intel.
export PATH="$PATH:$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/usr/local/opt/rustup/bin"
built="target/release/$program"
# An older build must not be installed if Cargo's settings put the new one elsewhere.
rm -f "$built"
cargo build --release --locked --target-dir target
if [ ! -f "$built" ]; then
  echo "Cargo did not create $built. Check build.target in your Cargo settings." >&2
  exit 1
fi

ours() {
  [ "$(plutil -extract CFBundleIdentifier raw "$1/Contents/Info.plist" 2>/dev/null)" = "$id" ]
}
if [ -e "$app" ] && ! ours "$app"; then
  echo "$app is another app, so it stays as it is." >&2
  exit 1
fi

# macOS ties permissions, like notifications, to an app's signature. A certificate that
# stays the same keeps them after an update. It has a keychain of its own, for this app only.
if [ ! -f "$signing/fingerprint" ]; then
  echo "Creating a certificate to sign the app on this Mac"
  rm -rf "$signing"
  (
    umask 077
    mkdir -p "$signing"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cat > "$work/request" <<'END'
[req]
distinguished_name = name
x509_extensions = usage
prompt = no
[name]
CN = Vellkite local signing
[usage]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
END
    /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$work/request" \
      -keyout "$work/key" -out "$work/certificate" 2>/dev/null
    /usr/bin/openssl rand -hex 32 > "$signing/password"
    password=$(cat "$signing/password")
    /usr/bin/openssl pkcs12 -export -inkey "$work/key" -in "$work/certificate" \
      -out "$work/identity" -passout "pass:$password"
    security create-keychain -p "$password" "$signing/client.keychain-db"
    security set-keychain-settings "$signing/client.keychain-db"
    security import "$work/identity" -k "$signing/client.keychain-db" -f pkcs12 \
      -P "$password" -T /usr/bin/codesign >/dev/null
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" \
      "$signing/client.keychain-db" >/dev/null
    /usr/bin/openssl x509 -in "$work/certificate" -noout -fingerprint -sha1 |
      sed 's/.*=//; s/://g' > "$signing/fingerprint"
  )
fi

new="target/$name.app"
rm -rf "$new"
mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources"
cp "$built" "$new/Contents/MacOS/"
cp assets/AppIcon.icns "$new/Contents/Resources/"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
build=$(git rev-list --count HEAD 2>/dev/null || echo 1)
cat > "$new/Contents/Info.plist" <<END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>$id</string>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundleExecutable</key><string>$program</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$build</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
END
security unlock-keychain -p "$(cat "$signing/password")" "$signing/client.keychain-db"
codesign --force --keychain "$signing/client.keychain-db" -s "$(cat "$signing/fingerprint")" "$new"
codesign --verify --strict "$new"

# Threads run in the engine, so they continue while the app restarts.
programs="^($app/Contents/MacOS/$program|$old/Contents/MacOS/omo-client-gpui)"
running() { pgrep -f "$programs" >/dev/null; }
if running; then
  pkill -f "$programs"
  for _ in $(seq 50); do
    running || break
    sleep 0.1
  done
fi
rm -rf "$app"
ditto "$new" "$app"
rm -rf "$new"
# Removes the app under its old name. Its settings are elsewhere and stay.
if ours "$old"; then
  rm -rf "$old"
fi
open "$app"
echo "Installed $app ($version, build $build)"
