#!/bin/sh
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
target=${CARGO_TARGET_DIR:-$root/target}
triple=${1:-x86_64-pc-windows-gnu}

cargo build --release --locked --target $triple
mkdir -p dist
out=dist/flense-$version-windows-x86_64.zip
python3 -I - "$out" "$target/$triple/release/flense.exe" "$target/$triple/release/flense-cli.exe" README.md <<'EOF'
import os, sys, zipfile
with zipfile.ZipFile(sys.argv[1], "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for f in sys.argv[2:]:
        z.write(f, "Flense/" + os.path.basename(f))
EOF
ls -lh "$out"
