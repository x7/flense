#!/bin/sh
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
bin=${1:-$root/target/release/flense}
app=$root/dist/Flense.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
icons=$(mktemp -d)/flense.iconset

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons"
cp "$bin" "$app/Contents/MacOS/flense"
sed "s/@VERSION@/$version/" "$root/packaging/macos/Info.plist" > "$app/Contents/Info.plist"

for size in 16 32 128 256; do
    sips -z $size $size "$root/app/assets/flense.png" --out "$icons/icon_${size}x${size}.png" > /dev/null
done

iconutil -c icns "$icons" -o "$app/Contents/Resources/flense.icns"
codesign --force --sign - "$app"
