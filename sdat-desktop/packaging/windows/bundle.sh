#!/usr/bin/env bash
# Builds dist/SDAT-windows-x86_64.zip: the app plus every runtime file it loads, laid out as one relocatable prefix.
# Run from the repository root in an MSYS2 UCRT64 shell. GLib, GTK, gdk-pixbuf, GIO and GStreamer find their data,
# modules and plugins relative to their own DLLs in <prefix>/bin, so the zip runs from any folder.
set -euo pipefail

[[ ${MSYSTEM:-} == UCRT64 ]] || { echo "run this in an MSYS2 UCRT64 shell" >&2; exit 1; }
src=$MSYSTEM_PREFIX
dist=dist/SDAT
zip_file=dist/SDAT-windows-x86_64.zip

# playbin3 -> playback; rgvolume, rglimiter -> replaygain (src/player/replaygain.rs);
# DASH and HLS manifests -> adaptivedemux2 (dashdemux2, hlsdemux2; src/player/audio_cache.rs on_element_added);
# https -> soup (souphttpsrc, which needs glib-networking); fMP4 -> isomp4; FLAC -> flac + audioparsers;
# AAC -> audioparsers + faad; output -> autodetect + wasapi2 or directsound; bit-perfect -> wasapi2sink in exclusive
# mode (src/player/output.rs).
plugins=(
  coreelements typefindfunctions playback audioconvert audioresample volume
  audioparsers isomp4 flac replaygain soup autodetect directsound
  adaptivedemux2 faad wasapi2
)
checked_elements=(
  playbin3 decodebin3 filesrc souphttpsrc dashdemux2 hlsdemux2 qtdemux
  flacparse flacdec aacparse faad rgvolume rglimiter audioconvert audioresample volume identity autoaudiosink wasapi2sink
)

cargo build -p sdat-desktop --release --locked
target=$(cargo metadata --format-version 1 --no-deps | sed -nE 's/.*"target_directory":"([^"]*)".*/\1/p' | sed 's#\\\\#/#g')
exe=$target/release/sdat-desktop.exe

rm -rf dist
mkdir -p "$dist/bin" "$dist/lib/gstreamer-1.0" "$dist/lib/gio/modules" "$dist/share/glib-2.0/schemas" "$dist/share/icons"
# GApplication starts its single-instance session bus through gdbus.exe beside the GIO DLL.
cp "$exe" "$src/bin/gdbus.exe" "$dist/bin/"

# The binary's build-time schema directory is a path on this machine, so the app needs these beside it.
cp "$src"/share/glib-2.0/schemas/*.xml "$dist/share/glib-2.0/schemas/"
cp sdat-desktop/internal/settings/com.nichokas.SDAT.Desktop.gschema.xml sdat-desktop/internal/settings/dev.dergs.Tonearm.gschema.xml "$dist/share/glib-2.0/schemas/"
glib-compile-schemas "$dist/share/glib-2.0/schemas"

cp -r "$src/share/icons/Adwaita" "$src/share/icons/hicolor" "$dist/share/icons/"
if [[ -d $src/etc/fonts ]]; then
  mkdir -p "$dist/etc"
  cp -r "$src/etc/fonts" "$dist/etc/"
fi

for p in "${plugins[@]}"; do
  [[ -f $src/lib/gstreamer-1.0/libgst$p.dll ]] || { echo "missing GStreamer plugin: $p" >&2; exit 1; }
  cp "$src/lib/gstreamer-1.0/libgst$p.dll" "$dist/lib/gstreamer-1.0/"
done
cp "$src"/lib/gio/modules/*.dll "$dist/lib/gio/modules/"

# gdk-pixbuf resolves relative paths in loaders.cache against the prefix, so strip everything before lib\.
loaders=lib/gdk-pixbuf-2.0/2.10.0/loaders
mkdir -p "$dist/$loaders"
cp "$src/$loaders"/*.dll "$dist/$loaders/"
gdk-pixbuf-query-loaders "$dist/$loaders"/*.dll \
  | sed -E 's#^"(.*[\\/])?lib([\\/]+)gdk-pixbuf-2\.0#"lib\2gdk-pixbuf-2.0#' > "$dist/${loaders%/loaders}/loaders.cache"
# Only the module lines name files; pattern lines such as XPM's "/* XPM */" also start with a slash.
if absolute=$(grep -E '^"([A-Za-z]:|/).*\.dll"' "$dist/${loaders%/loaders}/loaders.cache"); then
  echo "loaders.cache still holds absolute paths:" >&2
  echo "$absolute" >&2
  exit 1
fi

# Everything in the prefix that loads code at run time must be scanned, not only the executable.
roots=("$dist/bin/sdat-desktop.exe" "$dist/bin/gdbus.exe" "$dist/lib/gstreamer-1.0"/*.dll "$dist/lib/gio/modules"/*.dll "$dist/$loaders"/*.dll)
# Unresolved entries are not checked here: ntldd also recurses into Windows' own DLLs, whose optional imports
# (PdmUtilities.dll, wtdccm.dll, ...) are missing on the runner. The self-test below loads the bundle instead.
deps=$(ntldd -R "${roots[@]}")
src_win=$(cygpath -m "$src")
sed -nE 's/^[[:space:]]*[^[:space:]]+ => (.+) \(0x[0-9a-fA-F]+\)[[:space:]]*$/\1/p' <<<"$deps" | sort -u | while read -r dll; do
  dll=$(cygpath -m "$dll")
  # Windows' own DLLs (kernel32, ucrtbase, ...) are on every machine; only this prefix's are bundled.
  if [[ ${dll,,} == "${src_win,,}"/* && ! -e $dist/bin/${dll##*/} ]]; then
    cp "$dll" "$dist/bin/"
  fi
done

PS4='+ $(date +%T) '
set -x
# Run the tools from the bundle with only Windows' own folders on PATH: this proves the DLL set is complete and
# that schemas and plugins are found by relocation.
tools=(gsettings.exe gst-inspect-1.0.exe gst-launch-1.0.exe)
for t in "${tools[@]}"; do cp "$src/bin/$t" "$dist/bin/"; done
clean=(env -i "SYSTEMROOT=${SYSTEMROOT:?}" PATH=/c/Windows/System32 "GST_REGISTRY=$(cygpath -m "$PWD")/dist/registry.bin")
schemas=$(timeout 60 "${clean[@]}" "$dist/bin/gsettings.exe" list-schemas)
grep -qx com.nichokas.SDAT.Desktop <<<"$schemas"
grep -qx dev.dergs.Tonearm <<<"$schemas"
# The app takes no flags and stays open, so it passes when it is still running after 20 s. Its output goes to a
# file, and it is killed by image name, because the msys wrapper does not pass signals on to a native process.
"${clean[@]}" "$dist/bin/sdat-desktop.exe" </dev/null >dist/launch.log 2>&1 &
sleep 20
running=$(tasklist //FI "IMAGENAME eq sdat-desktop.exe" //NH)
taskkill //F //T //IM sdat-desktop.exe >/dev/null 2>&1 || true
taskkill //F //IM gdbus.exe >/dev/null 2>&1 || true
wait || true
if [[ $running != *sdat-desktop.exe* ]]; then
  cat dist/launch.log >&2
  echo "the bundled app did not survive its first 20 s" >&2
  exit 1
fi
rm dist/launch.log
for e in "${checked_elements[@]}"; do
  timeout 120 "${clean[@]}" "$dist/bin/gst-inspect-1.0.exe" --exists "$e" || { echo "GStreamer element not found in the bundle: $e" >&2; exit 1; }
done
# Exclusive mode came to wasapi2sink in GStreamer 1.28; without it bit-perfect playback falls back to shared output.
wasapi=$(timeout 120 "${clean[@]}" "$dist/bin/gst-inspect-1.0.exe" wasapi2sink)
grep -q '^ *exclusive ' <<<"$wasapi" \
  || { echo "wasapi2sink in the bundle has no exclusive mode" >&2; exit 1; }
# TLS through glib-networking's gio module, the one thing a plain element check cannot show.
# Three tries, so a network blip on the runner does not fail the build.
for try in 1 2 3; do
  MSYS2_ARG_CONV_EXCL='*' timeout 60 "${clean[@]}" "$dist/bin/gst-launch-1.0.exe" -q souphttpsrc location=https://example.com/ num-buffers=1 '!' fakesink && break
  [[ $try == 3 ]] && { echo "https through the bundled GStreamer failed" >&2; exit 1; }
  sleep 5
done
for t in "${tools[@]}"; do rm "$dist/bin/$t"; done
rm -f dist/registry.bin
set +x

(cd dist && zip -qr "${zip_file#dist/}" SDAT)
echo "wrote $zip_file"
