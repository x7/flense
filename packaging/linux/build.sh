#!/bin/sh
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=${CARGO_TARGET_DIR:-$root/target}
here=packaging/linux
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT

cargo build --release --locked
mkdir -p dist

flat=$tmp/flense-$version
mkdir "$flat"
cp "$target/release/flense" "$target/release/flense-cli" "$here/install.sh" "$here/flense.desktop" app/assets/flense.png README.md "$flat"
chmod +x "$flat/install.sh"
tar -C "$tmp" -czf "dist/flense-$version-linux-x86_64.tar.gz" "flense-$version"

deb=$tmp/deb
install -Dm755 "$target/release/flense" "$deb/usr/bin/flense"
install -Dm755 "$target/release/flense-cli" "$deb/usr/bin/flense-cli"
install -Dm644 app/assets/flense.png "$deb/usr/share/icons/hicolor/256x256/apps/flense.png"
install -Dm644 app/assets/flense.svg "$deb/usr/share/icons/hicolor/scalable/apps/flense.svg"
install -Dm644 "$here/flense.desktop" "$deb/usr/share/applications/flense.desktop"
mkdir -p "$deb/DEBIAN"
libc=$(objdump -T "$target/release/flense" "$target/release/flense-cli" | grep -o 'GLIBC_[0-9.]*' | sort -V | tail -1 | cut -d_ -f2)
cat > "$deb/DEBIAN/control" <<EOF
Package: flense
Version: $version
Architecture: amd64
Maintainer: x7
Section: devel
Priority: optional
Installed-Size: $(du -sk "$deb/usr" | cut -f1)
Depends: libc6 (>= $libc), libgcc-s1, libgl1, libegl1, libx11-6, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: alsa-utils | pulseaudio-utils | pipewire-bin
Description: Flash decompiler and editor
 Opens SWF files, shows what is inside, edits it and exports it,
 including to FLA.
EOF
dpkg-deb --root-owner-group --build "$deb" "dist/flense_${version}_amd64.deb"
ls -lh dist
