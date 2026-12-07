#!/usr/bin/env bash
# One-liner:
#   curl -sSfL https://github.com/FdClemente/plex-deck/releases/latest/download/install.sh | bash
set -euo pipefail

REPO="FdClemente/plex-deck"
DEST="${HOME}/.local/bin/plex-deck"
URL="https://github.com/${REPO}/releases/latest/download/plex-deck"

mkdir -p "$(dirname "$DEST")"
echo "Downloading Plex Deck…"
curl -sSfL "$URL" -o "$DEST"
chmod +x "$DEST"

if ! command -v ldconfig >/dev/null || ! ldconfig -p 2>/dev/null | grep -q libmpv; then
  echo "Need libmpv on the system (SteamOS already has it)."
fi

if command -v steamos-add-to-steam >/dev/null; then
  steamos-add-to-steam "$DEST" && echo "Added to Steam. Gaming Mode library — Proton off."
fi

echo
echo "Installed: $DEST"
echo "Run:      plex-deck"
echo "Path:     export PATH=\"\$HOME/.local/bin:\$PATH\""
