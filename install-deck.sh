#!/usr/bin/env bash
# Builds and installs Plex Deck on the Steam Deck.
# Run in Desktop Mode. Touches nothing system-wide and never disables readonly.
set -euo pipefail

cd "$(dirname "$0")"

if ! command -v cargo >/dev/null; then
  echo "Rust not found. Install it with:"
  echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
  exit 1
fi

# libmpv.so ships with SteamOS; if it is missing, fail here with a clear message.
if ! ldconfig -p | grep -q libmpv; then
  echo "libmpv not found on the system. On SteamOS:"
  echo "  sudo steamos-readonly disable && sudo pacman -S mpv"
  exit 1
fi

cargo build --release -p app

BIN="$PWD/target/release/plex-deck"
DEST="$HOME/.local/bin/plex-deck"
mkdir -p "$(dirname "$DEST")"
install -m755 "$BIN" "$DEST"

echo
echo "Installed at: $DEST"
echo
if command -v steamos-add-to-steam >/dev/null; then
  steamos-add-to-steam "$DEST" && echo "Added to Steam. Gaming Mode library, Proton off."
else
  echo "To launch it in Gaming Mode:"
  echo "  Settings → Steam library → Add tile"
  echo "  or: Steam → Add a Non-Steam Game → $DEST  (Proton OFF)"
fi
