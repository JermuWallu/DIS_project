#!/bin/bash
# Adds the client to the desktop's application menu, with the game's logo as its icon. On Wayland
# this is also where the window gets its icon from.
#
# Input:  optional URL of the account service (default http://localhost:8080), e.g.
#           scripts/install_launcher.sh http://192.168.1.61:8080
# Output: builds the client and writes ~/.local/share/applications/woah.desktop. Delete that file
#         to undo it; run the script again after changing the client or moving the repository.
set -euo pipefail
cd "$(dirname "$0")/.."

url="${1:-http://localhost:8080}"
menu="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

cargo build --release -p client
mkdir -p "$menu"
# The file has the same name as the window's app id (crates/client/src/main.rs).
cat >"$menu/woah.desktop" <<ENTRY
[Desktop Entry]
Type=Application
Name=World of Amazing Heroes
Comment=Client of the WOAH prototype
Exec="$PWD/target/release/client" --account-url "$url"
Icon=$PWD/crates/client/assets/logo.png
StartupWMClass=woah
Categories=Game;
ENTRY
echo "added $menu/woah.desktop (account service: $url)"
