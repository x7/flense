#!/bin/sh
set -e
here=$(cd "$(dirname "$0")" && pwd)
share=${XDG_DATA_HOME:-$HOME/.local/share}

install -Dm755 "$here/flense" "$HOME/.local/bin/flense"
install -Dm755 "$here/flense-cli" "$HOME/.local/bin/flense-cli"
install -Dm644 "$here/flense.png" "$share/icons/hicolor/256x256/apps/flense.png"
install -Dm644 "$here/flense.desktop" "$share/applications/flense.desktop"
sed -i "s|^Exec=flense|Exec=$HOME/.local/bin/flense|" "$share/applications/flense.desktop"
echo "Flense is in your app menu now."
