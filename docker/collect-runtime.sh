#!/bin/sh
# Collect the GStreamer plugins neolink-hub uses, plus every shared library
# that they and the neolink binary need, into a directory tree that is then
# copied onto a slim Debian base image.
#
# Debian's GStreamer packages depend on everything any of their plugins can
# use (GTK, Mesa/LLVM, Wayland, speech synthesis, ...), which made the image
# about 700 MB. neolink only uses a few dozen plugins, so only those and
# their libraries are copied.
#
# Usage: collect-runtime.sh <neolink binary> <dpkg status of the base> <dest>
#
# Libraries owned by a package that is already installed in the base image
# (per its dpkg status file) are skipped, so they stay managed by dpkg there.
set -eu

binary=$1
base_status=$2
dest=$3

# GStreamer plugins (libgst<name>.so) used by neolink-hub:
#
# RTSP server and stream pipelines:
#   coreelements (queue, queue2, fakesink, ...), app (appsrc, appsink),
#   videoparsersbad (h264parse, h265parse), rtp (rtph264pay, rtph265pay,
#   rtpL16pay, rtpjpegpay), rtpmanager (rtpbin), udp (UDP transport),
#   audioparsers (aacparse), faad and libav (AAC decoding), adpcmdec,
#   audioconvert, audioresample, audiotestsrc, volume
# "Stream not ready" splash: videotestsrc, pango (textoverlay), jpeg
#   (jpegenc), videoconvertscale
# `image` command: playback (decodebin), typefindfunctions, libav
#   (H.264/H.265 decoders), jpeg
# `talk` command: decodebin of common audio files (wavparse, id3demux,
#   isomp4, matroska, ogg, vorbis, opus, flac, mpg123, libav), adpcmenc,
#   microphone sources (autodetect, pulseaudio), rawparse, audiorate
plugins="
coreelements app audioconvert audioresample audiotestsrc audiorate volume
videotestsrc videoconvertscale pango playback typefindfunctions rawparse
pbtypes ogg opus vorbis
rtp rtpmanager udp audioparsers jpeg autodetect wavparse id3demux isomp4
matroska flac mpg123 pulseaudio
videoparsersbad faad adpcmdec adpcmenc
libav
"

coreelements=$(find /usr/lib -name libgstcoreelements.so | head -n1)
if [ -z "$coreelements" ]; then
  echo "GStreamer plugin directory not found" >&2
  exit 1
fi
plugindir=$(dirname "$coreelements")

base_pkgs=$(mktemp)
awk '/^Package:/ { p = $2 } /^Status: .* installed$/ { print p }' \
  "$base_status" | sort -u > "$base_pkgs"

files=$(mktemp)
for name in $plugins; do
  plugin="$plugindir/libgst$name.so"
  if [ ! -f "$plugin" ]; then
    echo "Missing GStreamer plugin: $plugin" >&2
    exit 1
  fi
  echo "$plugin" >> "$files"
done

# Shared library closure (ldd lists indirect dependencies too)
libs=$(mktemp)
for f in "$binary" $(cat "$files"); do
  if ldd "$f" | grep -q "not found"; then
    echo "Unresolved libraries for $f:" >&2
    ldd "$f" | grep "not found" >&2
    exit 1
  fi
  ldd "$f" | awk '$2 == "=>" && $3 ~ /^\// { print $3 } $1 ~ /^\// { print $1 }'
done | sort -u > "$libs"
cat "$libs" >> "$files"

owner() {
  # dpkg knows a file by the path its package ships, which on merged-/usr
  # systems may differ from the path ldd prints.
  for p in "$1" "/usr$1" "${1#/usr}"; do
    if pkg=$(dpkg -S "$p" 2>/dev/null); then
      echo "${pkg%%:*}"
      return 0
    fi
  done
  return 0
}

copied=0
skipped=0
for f in $(sort -u "$files"); do
  pkg=$(owner "$f")
  if [ -n "$pkg" ] && grep -qx "$pkg" "$base_pkgs"; then
    skipped=$((skipped + 1))
    continue
  fi
  # /lib is a symlink to /usr/lib on the base image: never create a real
  # /lib directory in the copied tree.
  case "$f" in
    /usr/*) target="$f" ;;
    *) target="/usr$f" ;;
  esac
  mkdir -p "$dest$(dirname "$target")"
  cp -L "$f" "$dest$target"
  copied=$((copied + 1))
done

echo "Copied $copied files, $skipped already provided by the base image"
du -sh "$dest"
