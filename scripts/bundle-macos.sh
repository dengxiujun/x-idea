#!/usr/bin/env bash
# Assembles "dist/X IDEA.app" from a cargo build.
#
# The bundle matters on macOS for two reasons: the application menu takes its title from
# CFBundleName (a bare binary shows the process name), and launching a bundle opens no terminal.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
profile="${1:-debug}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/app/Cargo.toml" | head -n 1)"

if [[ "$profile" == "release" ]]; then
  cargo build --release -p x-idea
  binary="$root/target/release/x-idea"
else
  cargo build -p x-idea
  binary="$root/target/debug/x-idea"
fi

app="$root/dist/X IDEA.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/x-idea"
if [[ -f "$root/crates/app/assets/AppIcon.icns" ]]; then
  cp "$root/crates/app/assets/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
fi

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>X IDEA</string>
  <key>CFBundleDisplayName</key>
  <string>X IDEA</string>
  <key>CFBundleIdentifier</key>
  <string>dev.xidea.ide</string>
  <key>CFBundleExecutable</key>
  <string>x-idea</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version:-0.1.0}</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
PLIST

touch "$app"
echo "built $app"
