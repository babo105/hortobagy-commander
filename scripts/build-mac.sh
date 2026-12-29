#!/bin/sh
# Builds universal binaries and Hortobagy Commander.app into dist/mac. Run on a Mac.
set -eu
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=11.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
for t in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --locked --target "$t"
done
bundle="dist/mac/Hortobagy Commander.app"
app="$bundle/Contents"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
mkdir -p "$app/MacOS" "$app/Resources/plugins"
cp plugins/*.wasm "$app/Resources/plugins"
for b in hc hc-gui; do
    lipo -create -output "dist/mac/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b"
done
mv dist/mac/hc-gui "$app/MacOS/hc-gui"
cat > "$app/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Hortobágy Commander</string>
<key>CFBundleIdentifier</key><string>io.github.babo105.hortobagy-commander</string>
<key>CFBundleExecutable</key><string>hc-gui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
P
codesign --force --sign - dist/mac/hc "$bundle"
echo "Ready: dist/mac"
