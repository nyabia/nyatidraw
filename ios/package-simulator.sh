#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
target=aarch64-apple-ios-sim
driver="$root/target/$target/ipad/nyatidraw"
bundle="$root/target/$target/ipad/NyatiDraw.app"

sh "$root/ios/build-ipad.sh" --simulator "$@"

rm -rf "$bundle"
mkdir -p "$bundle"
cp "$driver" "$bundle/nyatidraw"
cp "$root/ios/Info.plist" "$bundle/Info.plist"
cp "$root/crates/editor-gpui/assets/IBM-Plex-LICENSE.txt" "$bundle/"
partial="$root/target/$target/ipad/IconInfo.plist"
xcrun actool "$root/ios/Assets.xcassets" --compile "$bundle" --platform iphonesimulator \
    --minimum-deployment-target 17.0 --target-device ipad --app-icon AppIcon \
    --output-partial-info-plist "$partial" >&2
/usr/libexec/PlistBuddy -c "Merge '$partial'" "$bundle/Info.plist"
codesign --force --sign - "$bundle"

printf '%s\n' "$bundle"
