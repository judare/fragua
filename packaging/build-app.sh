#!/bin/zsh
# Build the release binary and install "Fragua.app" into /Applications
# (Finder, Spotlight, Raycast and the Dock can open it; no terminal needed).
# CI (.github/workflows/release.yml) sets BUNDLE_ONLY=1 (build the bundle, don't install),
# PROFILE=release and VERSION from the tag.
set -euo pipefail
cd "$(dirname "$0")/.."
source "$HOME/.cargo/env" 2>/dev/null || true

APP_NAME="Fragua"
DEST="/Applications/$APP_NAME.app"
WORK="target/bundle/$APP_NAME.app"
VERSION=${VERSION:-$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')}
PROFILE=${PROFILE:-fastrelease}

# `fastrelease`: optimized without LTO, incremental — a rebuild after a change takes seconds.
# Utility QoS: lower priority than what the user is doing, so the Mac stays responsive.
FRAGUA_VERSION="$VERSION" /usr/sbin/taskpolicy -c utility cargo build --profile "$PROFILE" -p juan-terminal

rm -rf "$WORK"
mkdir -p "$WORK/Contents/MacOS" "$WORK/Contents/Resources"
cp "target/$PROFILE/juan-terminal" "$WORK/Contents/MacOS/juan-terminal"

# Icon: 1024 PNG (rounded photo) -> iconset -> icns.
ICONSET=target/bundle/AppIcon.iconset
rm -rf "$ICONSET" && mkdir -p "$ICONSET"
PNG=packaging/icon.png
for s in 16 32 128 256 512; do
  sips -z $s $s "$PNG" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$PNG" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$WORK/Contents/Resources/AppIcon.icns"

cat > "$WORK/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME</string>
  <key>CFBundleIdentifier</key><string>dev.juan-terminal.app</string>
  <key>CFBundleExecutable</key><string>juan-terminal</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$(date +%Y%m%d%H%M)</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Dictar mensajes a Claude, grabar notas de voz para WhatsApp y usar el micrófono en páginas del navegador.</string>
  <key>NSCameraUsageDescription</key><string>Usar la cámara en páginas del navegador (videollamadas).</string>
  <key>CFBundleURLTypes</key>
  <array>
    <dict>
      <key>CFBundleURLName</key><string>WhatsApp link</string>
      <key>CFBundleURLSchemes</key>
      <array><string>whatsapp</string></array>
    </dict>
  </array>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeName</key><string>Office document or PDF</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Default</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>com.adobe.pdf</string>
        <string>org.openxmlformats.wordprocessingml.document</string>
        <string>org.openxmlformats.wordprocessingml.document.macroenabled</string>
        <string>org.openxmlformats.spreadsheetml.sheet</string>
        <string>org.openxmlformats.spreadsheetml.sheet.macroenabled</string>
        <string>org.openxmlformats.presentationml.presentation</string>
        <string>org.openxmlformats.presentationml.presentation.macroenabled</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Markdown, text or source code</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Default</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>net.daringfireball.markdown</string>
        <string>public.plain-text</string>
        <string>public.source-code</string>
        <string>public.script</string>
        <string>public.json</string>
        <string>public.yaml</string>
        <string>public.css</string>
        <string>public.log</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Image, video or audio</string>
      <key>CFBundleTypeRole</key><string>Viewer</string>
      <key>LSHandlerRank</key><string>Default</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.image</string>
        <string>public.movie</string>
        <string>public.audio</string>
      </array>
    </dict>
    <dict>
      <key>CFBundleTypeName</key><string>Document</string>
      <key>CFBundleTypeRole</key><string>Editor</string>
      <key>LSHandlerRank</key><string>Alternate</string>
      <key>LSItemContentTypes</key>
      <array>
        <string>public.text</string>
        <string>public.source-code</string>
        <string>public.data</string>
        <string>public.content</string>
      </array>
    </dict>
  </array>
</dict>
</plist>
PLIST

# Sign with the stable local identity if it exists (see create-signing-cert.sh): macOS keeps
# folder permissions across rebuilds. Otherwise ad-hoc (permissions may be asked again).
if security find-identity -p codesigning 2>/dev/null | grep -q "Juan Terminal Dev"; then
  codesign --force --deep --sign "Juan Terminal Dev" "$WORK" >/dev/null
else
  codesign --force --deep --sign - "$WORK" >/dev/null
fi

if [[ -n "${BUNDLE_ONLY:-}" ]]; then echo "Built $WORK"; exit 0; fi

# Replace the installed copy (quit it first).
# A normal quit first: the app saves terminals' output, open files, Claude sessions and what
# was playing on quit, so the next launch picks up where it was. pkill only if it hangs.
if pgrep -x juan-terminal >/dev/null; then
  osascript -e 'tell application id "dev.juan-terminal.app" to quit' >/dev/null 2>&1 || true
  for _ in $(seq 1 20); do
    pgrep -x juan-terminal >/dev/null || break
    sleep 0.5
  done
fi
pkill -x juan-terminal 2>/dev/null || true
sleep 0.5
rm -rf "$DEST" "/Applications/Juan Terminal.app"  # old name (before Fragua)
cp -R "$WORK" "$DEST"
# Let Launch Services / Spotlight / Raycast pick it up right away.
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$DEST" >/dev/null 2>&1 || true
echo "Installed $DEST"
