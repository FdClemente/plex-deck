#!/usr/bin/env bash
# Copy the binary and every non-glibc shared lib it needs, so SteamOS
# does not have to ship libmpv.
set -euo pipefail
BIN="${1:-target/release/plex-deck}"
OUT="${2:-dist}"
LIB="$OUT/lib"
mkdir -p "$LIB"
cp "$BIN" "$OUT/plex-deck"
chmod +x "$OUT/plex-deck"

copy_needed() {
  local file=$1
  ldd "$file" 2>/dev/null | awk '/=> \// { print $3 } /^\// { print $1 }' | while read -r so; do
    [ -n "$so" ] && [ -f "$so" ] || continue
    local base
    base="$(basename "$so")"
    case "$base" in
      libc.so*|libm.so*|libdl.so*|librt.so*|libpthread.so*|libgcc_s.so*|ld-linux*|linux-vdso*)
        continue
        ;;
    esac
    if [ ! -e "$LIB/$base" ]; then
      cp -a "$so" "$LIB/"
      copy_needed "$so"
    fi
  done
}

copy_needed "$OUT/plex-deck"
# Follow SONAME symlinks so libmpv.so.2 is a real file.
find "$LIB" -type l | while read -r link; do
  target="$(readlink -f "$link")"
  [ -f "$target" ] || continue
  rm -f "$link"
  cp -a "$target" "$LIB/$(basename "$link")"
done

tar -C "$OUT" -czf "$OUT/plex-deck-linux-x64.tar.gz" plex-deck lib
echo "packed $OUT/plex-deck-linux-x64.tar.gz"
ls -lh "$OUT/plex-deck" "$OUT/plex-deck-linux-x64.tar.gz" || true
echo "bundled libs: $(find "$LIB" -maxdepth 1 ! -path "$LIB" | wc -l) files, $(du -sh "$LIB" | cut -f1)"
