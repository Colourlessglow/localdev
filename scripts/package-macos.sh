#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
mode=${1:-release}
case "$mode" in
    release|dmg) profile=release; cargo build --locked --release ;;
    debug) profile=debug; cargo build --locked --profile debug ;;
    *) echo 'Usage: scripts/package-macos.sh [release|debug|dmg]' >&2; exit 2 ;;
esac
work=$(mktemp -d "target/$profile/.localdev-package.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM
app="target/$profile/Localdev.app"
artwork="packages/localdev/assets/Localdev.png"
iconset="$work/Localdev.iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"
for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$artwork" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    retina=$((size * 2))
    sips -z "$retina" "$retina" "$artwork" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/Localdev.icns"
cp LICENSE "$app/Contents/Resources/LICENSE"
cp NOTICE "$app/Contents/Resources/NOTICE"
version=$(awk '
    /^\[package\]/ { in_pkg = 1; next }
    /^\[/ { in_pkg = 0 }
    in_pkg && /^version[[:space:]]*=/ {
        sub(/^[^"]*"/, "")
        sub(/".*/, "")
        print
        exit
    }
' packages/localdev/Cargo.toml)
test -n "$version" || { echo 'Failed to read version from packages/localdev/Cargo.toml' >&2; exit 1; }
build_version=${BUNDLE_VERSION:-$(git rev-list --count HEAD 2>/dev/null || printf '%s' "$version")}
sign_identity=${CODESIGN_IDENTITY:--}
# Replace the executable without truncating a running proxy's mapped binary.
binary="$app/Contents/MacOS/Localdev"
cp "target/$profile/localdev" "$binary.new"
mv -f "$binary.new" "$binary"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDisplayName</key><string>Localdev</string>
<key>CFBundleName</key><string>Localdev</string>
<key>CFBundleIdentifier</key><string>dev.localdev.desktop</string>
<key>CFBundleExecutable</key><string>Localdev</string>
<key>CFBundleIconFile</key><string>Localdev.icns</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$build_version</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key>
<string>Localdev 会连接你指定的局域网 IP 和端口，用于测试连接、按需读取网页标题与图标，并将本机的 HTTPS 请求转发到开发服务。</string>
</dict></plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
plutil -extract NSLocalNetworkUsageDescription raw -expect string -o - "$app/Contents/Info.plist" | grep -q '[^[:space:]]'
icon=$(plutil -extract CFBundleIconFile raw -expect string -o - "$app/Contents/Info.plist")
test -s "$app/Contents/Resources/$icon"
test -s "$app/Contents/Resources/LICENSE"
test -s "$app/Contents/Resources/NOTICE"
if [ "$sign_identity" = "-" ]; then
    codesign --force --sign - "$app"
else
    codesign --force --options runtime --timestamp --sign "$sign_identity" "$app"
fi
codesign --verify --strict "$app"
# Rebuilding Contents in place leaves the .app directory's modification date unchanged.
touch "$app"
echo "$app"

if [ "$mode" = dmg ]; then
    version=$(plutil -extract CFBundleShortVersionString raw -o - "$app/Contents/Info.plist")
    arch=$(lipo -archs "$binary" | tr ' ' '-')
    output="target/$profile/Localdev-$version-$arch.dmg"
    mkdir "$work/stage"
    ditto "$app" "$work/stage/Localdev.app"
    ln -s /Applications "$work/stage/Applications"
    # Finder resolves the prebuilt layout against the Localdev volume name.
    cp packaging/macos/dmg/background.tiff "$work/stage/.background.tiff"
    cp packaging/macos/dmg/DS_Store "$work/stage/.DS_Store"
    hdiutil create -quiet -volname Localdev -format ULFO -fs APFS \
        -srcfolder "$work/stage" "$work/Localdev.dmg"
    hdiutil verify -quiet "$work/Localdev.dmg"
    mv -f "$work/Localdev.dmg" "$output"
    echo "$output"
fi
