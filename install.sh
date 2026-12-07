#!/usr/bin/env bash
# One-liner:
#   curl -sSfL https://github.com/FdClemente/plex-deck/releases/latest/download/install.sh | bash
set -euo pipefail

REPO="FdClemente/plex-deck"
BIN_DIR="${HOME}/.local/bin"
REAL="${BIN_DIR}/plex-deck.real"
WRAP="${BIN_DIR}/plex-deck"
URL="https://github.com/${REPO}/releases/latest/download/plex-deck"

mkdir -p "$BIN_DIR"
echo "Downloading Plex Deck…"
curl -sSfL "$URL" -o "$REAL"
chmod +x "$REAL"

# Steam's runtime hides system libmpv. The wrapper drops it and logs crashes.
cat > "$WRAP" << EOF
#!/bin/sh
unset LD_LIBRARY_PATH
unset LD_PRELOAD
export STEAM_RUNTIME=0
LOG="\${XDG_STATE_HOME:-\$HOME/.local/state}/plex-deck/launch.log"
mkdir -p "\$(dirname "\$LOG")"
exec "$REAL" "\$@" >>"\$LOG" 2>&1
EOF
chmod +x "$WRAP"

if ! command -v ldconfig >/dev/null || ! ldconfig -p 2>/dev/null | grep -q 'libmpv.so.2'; then
  echo "Need libmpv.so.2 (SteamOS has it). If this is not SteamOS, install mpv."
fi

if command -v steamos-add-to-steam >/dev/null; then
  steamos-add-to-steam "$WRAP" && echo "Added to Steam. Gaming Mode — Proton off."
fi

echo
echo "Installed: $WRAP"
echo "Log:       ~/.local/state/plex-deck/launch.log"
echo "Run:       plex-deck"
echo "Path:      export PATH=\"\$HOME/.local/bin:\$PATH\""
