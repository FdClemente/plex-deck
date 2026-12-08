#!/usr/bin/env bash
# One-liner:
#   curl -sSfL https://github.com/FdClemente/plex-deck/releases/latest/download/install.sh | bash
set -euo pipefail

REPO="FdClemente/plex-deck"
PREFIX="${HOME}/.local/opt/plex-deck"
WRAP="${HOME}/.local/bin/plex-deck"
URL="https://github.com/${REPO}/releases/latest/download/plex-deck-linux-x64.tar.gz"

mkdir -p "$PREFIX" "$(dirname "$WRAP")"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
echo "Downloading Plex Deck…"
curl -sSfL "$URL" -o "$TMP/plex-deck.tgz"
# Drop the previous lib/ so stale or dangling libs from older
# releases cannot shadow the new bundle or the host.
rm -rf "$PREFIX/lib"
tar -xzf "$TMP/plex-deck.tgz" -C "$PREFIX"
chmod +x "$PREFIX/plex-deck"

# Steam runtime hides system libs. We ship libmpv next to the binary.
cat > "$WRAP" << EOF
#!/bin/sh
unset LD_PRELOAD
export STEAM_RUNTIME=0
export LD_LIBRARY_PATH="$PREFIX/lib"
LOG="\${XDG_STATE_HOME:-\$HOME/.local/state}/plex-deck/launch.log"
mkdir -p "\$(dirname "\$LOG")"
exec "$PREFIX/plex-deck" "\$@" >>"\$LOG" 2>&1
EOF
chmod +x "$WRAP"

if command -v steamos-add-to-steam >/dev/null; then
  steamos-add-to-steam "$WRAP" && echo "Added to Steam. Gaming Mode — Proton off."
fi

echo
echo "Installed: $WRAP"
echo "Libs:      $PREFIX/lib"
echo "Log:       ~/.local/state/plex-deck/launch.log"
echo "Run:       plex-deck"
echo "Path:      export PATH=\"\$HOME/.local/bin:\$PATH\""
