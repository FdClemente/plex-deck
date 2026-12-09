#!/usr/bin/env bash
# Copy the binary and every non-glibc shared lib it needs, so SteamOS
# does not have to ship libmpv.
#
# Each lib is stored as a real file under its SONAME (e.g. libmpv.so.2),
# never as a symlink. Driver/display/audio interface libs are left out on
# purpose: on SteamOS they must come from the host, otherwise the bundled
# copies can clash with the GPU/audio stack.
set -euo pipefail
BIN="${1:-target/release/plex-deck}"
OUT="${2:-dist}"
LIB="$OUT/lib"
mkdir -p "$LIB"
cp "$BIN" "$OUT/plex-deck"
chmod +x "$OUT/plex-deck"

# glibc and friends: always from the host.
HOST_GLIBC=(
  'libc.so*' 'libm.so*' 'libdl.so*' 'librt.so*' 'libpthread.so*'
  'libgcc_s.so*' 'ld-linux*' 'linux-vdso*'
)
# GPU drivers, display servers (X11/Wayland), audio servers and system
# daemons: must match the host.
HOST_SYSTEM=(
  'libGL.so*' 'libGLX*' 'libGLdispatch*' 'libEGL*' 'libOpenGL*' 'libOpenCL*'
  'libglapi*' 'libvulkan*' 'libdrm*' 'libgbm*' 'libva*' 'libvdpau*'
  # X11: only the core client libs that Mesa/GL drivers and the X server
  # link against stay on the host. Other X extension libs (libXpresent,
  # libXss, libXv, libXtst, ...) are bundled: SteamOS does not ship all of
  # them (e.g. no libxpresent package), and they only depend on libX11/libXext.
  'libX11.so*' 'libX11-xcb*' 'libxcb*' 'libXau*' 'libXdmcp*'
  'libXext*' 'libXfixes*' 'libXxf86vm*' 'libXrender*' 'libXrandr*'
  'libXi.so*' 'libXcursor*' 'libXinerama*'
  'libwayland*' 'libdecor*'
  'libasound*' 'libpulse*' 'libjack*' 'libpipewire*' 'libsndio*'
  'libudev*' 'libsystemd*' 'libdbus*'
)

is_host_lib() {
  local base=$1 pat
  for pat in "${HOST_GLIBC[@]}" "${HOST_SYSTEM[@]}"; do
    # shellcheck disable=SC2254
    case "$base" in $pat) return 0 ;; esac
  done
  return 1
}

copy_needed() {
  local file=$1 so base real
  while read -r so; do
    [ -n "$so" ] || continue
    base="$(basename "$so")"
    # Already bundled, or deliberately left to the host.
    if [ -f "$LIB/$base" ] || is_host_lib "$base"; then
      continue
    fi
    # ldd reports the SONAME path, which is usually a symlink
    # (libmpv.so.2 -> libmpv.so.2.5.0). Copy the real file under the
    # SONAME name and recurse on it.
    real="$(readlink -f "$so")"
    [ -f "$real" ] || continue
    cp -L "$real" "$LIB/$base"
    chmod u+w "$LIB/$base"
    copy_needed "$real"
  done < <(ldd "$file" 2>/dev/null | awk '/=> \// { print $3 } /^\// { print $1 }')
}

copy_needed "$OUT/plex-deck"

# --- Sanity checks: fail the build instead of shipping a broken bundle. ---
dangling="$(find "$LIB" -type l -xtype l)"
if [ -n "$dangling" ]; then
  echo "error: dangling symlinks in $LIB:" >&2
  echo "$dangling" >&2
  exit 1
fi

ldd_out="$(LD_LIBRARY_PATH="$LIB" ldd "$OUT/plex-deck")"
if grep -q 'not found' <<<"$ldd_out"; then
  echo "error: unresolved shared libraries:" >&2
  grep 'not found' <<<"$ldd_out" >&2
  exit 1
fi

tar -C "$OUT" -czf "$OUT/plex-deck-linux-x64.tar.gz" plex-deck lib
echo "packed $OUT/plex-deck-linux-x64.tar.gz"
ls -lh "$OUT/plex-deck" "$OUT/plex-deck-linux-x64.tar.gz" || true
echo "bundled libs: $(find "$LIB" -maxdepth 1 ! -path "$LIB" | wc -l) files, $(du -sh "$LIB" | cut -f1)"
