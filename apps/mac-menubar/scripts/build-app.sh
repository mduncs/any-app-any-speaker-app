#!/bin/zsh
set -euo pipefail
SCRIPT_DIR=${0:A:h}
cd "$SCRIPT_DIR/.."
repo=${SCRIPT_DIR:h:h:h}
# A private ops/mac/build-env.sh, where present, picks the build volume and wraps Swift
# in a memory guard. Without it, output goes to ./target and Swift runs directly.
swift_runner=()
[[ -f $repo/ops/mac/build-env.sh ]] && source $repo/ops/mac/build-env.sh
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$repo/target}
# Build the Rust executables separately before bundling. The daemon may come from
# the integrated workspace; never silently produce a bundle missing either one.
for binary in audio-routed backend-mac-proof; do
  [[ -x "$CARGO_TARGET_DIR/release/$binary" ]] || {
    print -u2 "Missing executable: $CARGO_TARGET_DIR/release/$binary"
    exit 1
  }
done
# Nearby is part of the shipped app, not an optional VPN installation.
# A source build may supply its own prebuilt Go helper.
media=${AAAS_MEDIA_BIN:-"$CARGO_TARGET_DIR/release/aaas-media"}
if [[ -z ${AAAS_MEDIA_BIN:-} ]]; then
  (cd "$repo/bridge/net/link" && go build -tags aaas_app -trimpath -buildvcs=false -ldflags='-s -w' -p "${BUILD_JOBS:-2}" -o "$media" .)
fi
[[ -x "$media" ]] || { print -u2 "Missing Nearby helper: $media"; exit 1; }
# PREBUILT_SWIFT_DIR reuses a finished release product, so low boot-disk space can't block packaging when no source changed.
if [[ -n ${PREBUILT_SWIFT_DIR:-} ]]; then
  swift_product=$PREBUILT_SWIFT_DIR
else
  "${swift_runner[@]}" swift build -j 2 --scratch-path "$CARGO_TARGET_DIR/swift" --configuration release
  swift_product=$CARGO_TARGET_DIR/swift/out/Products/Release
  [[ -x "$swift_product/AnyAppAnySpeaker" ]] || swift_product=$CARGO_TARGET_DIR/swift/release
fi
APP_DIR="$PWD/bundle/Any App, Any Speaker.app"
mkdir -p "$APP_DIR/Contents/MacOS"
# Keep an obsolete launcher out of the bundle when updating an older build.
if [[ -e "$APP_DIR/Contents/MacOS/AnyAppLauncher" ]]; then
  previous=$(mktemp -d "$CARGO_TARGET_DIR/old-launcher.XXXXXXXX")
  mv "$APP_DIR/Contents/MacOS/AnyAppLauncher" "$previous/"
fi
cp "$swift_product/AnyAppAnySpeaker" "$APP_DIR/Contents/MacOS/AnyAppAnySpeaker"
cp "$CARGO_TARGET_DIR/release/"{audio-routed,backend-mac-proof} "$APP_DIR/Contents/MacOS/"
cp "$media" "$APP_DIR/Contents/MacOS/aaas-media"
cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.anyappanyspeaker.menubar</string>
<key>CFBundleName</key><string>Any App, Any Speaker</string>
<key>CFBundleDisplayName</key><string>Any App, Any Speaker</string>
<key>CFBundleExecutable</key><string>AnyAppAnySpeaker</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>14.2</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>Find nearby computers and share sound with the computer you pair over Wi-Fi or Ethernet.</string>
<key>NSAudioCaptureUsageDescription</key><string>Any App, Any Speaker captures system audio to route it to your selected speakers.</string>
<key>NSMicrophoneUsageDescription</key><string>Send the microphone or audio input you choose to an output on another computer. Input sharing starts only when you click Send.</string>
</dict></plist>
PLIST
# Signing can ask for keychain access. Opt in only when someone is present to
# handle a potential prompt: SIGN_APP=1 apps/mac-menubar/scripts/build-app.sh
# Sign nested executables first, then seal the app using the stable identity.
# The identity is a certificate SHA-1 or name from
# `security find-identity -v -p codesigning`: SIGN_IDENTITY, or one line in the
# git-ignored ops/mac/signing-identity.local.
if [[ ${SIGN_APP:-0} == 1 ]]; then
  identity=${SIGN_IDENTITY:-}
  local_identity="$repo/ops/mac/signing-identity.local"
  [[ -z $identity && -r $local_identity ]] && identity=$(<"$local_identity")
  [[ -n $identity ]] || { print -u2 'SIGN_APP=1 needs SIGN_IDENTITY (a certificate hash or name) or ops/mac/signing-identity.local.'; exit 1; }
  identifier=dev.anyappanyspeaker.menubar
  codesign --force --sign "$identity" --identifier com.aaas.media "$APP_DIR/Contents/MacOS/aaas-media"
  for binary in AnyAppAnySpeaker audio-routed backend-mac-proof; do
    codesign --force --sign "$identity" --identifier "$identifier" "$APP_DIR/Contents/MacOS/$binary"
  done
  codesign --force --sign "$identity" --identifier "$identifier" "$APP_DIR"
else
  print -u2 'Bundle is unsigned. Set SIGN_APP=1 to sign with the Apple Development identity.'
fi
print "$APP_DIR"
