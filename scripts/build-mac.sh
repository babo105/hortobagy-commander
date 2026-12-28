#!/bin/sh
# Builds universal binaries and NC2.app into dist/mac. Run on a Mac.
set -eu
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=11.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
for t in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --target "$t"
done
app=dist/mac/NC2.app/Contents
mkdir -p "$app/MacOS"
for b in nc2 nc2-gui; do
    lipo -create -output "dist/mac/$b" "target/aarch64-apple-darwin/release/$b" "target/x86_64-apple-darwin/release/$b"
done
mv dist/mac/nc2-gui "$app/MacOS/nc2-gui"
cat > "$app/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>NC2</string>
<key>CFBundleIdentifier</key><string>local.nc2</string>
<key>CFBundleExecutable</key><string>nc2-gui</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.3.0</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
P
codesign --force --sign - dist/mac/nc2 dist/mac/NC2.app
echo "Ready: dist/mac"
