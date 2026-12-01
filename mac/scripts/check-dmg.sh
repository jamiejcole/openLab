#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Checks a release disk image: it mounts, and holds "openLab <version>.app" (version = the image's file name),
# an Applications link to /Applications, the background picture (.background/background.tiff) and a Finder window
# layout (.DS_Store) that places the app and the link over it. The licence texts are not on the image (the app holds them).
set -euo pipefail

dmg="${1:?usage: check-dmg.sh <openLab-version.dmg>}"

name=$(basename "$dmg" .dmg)
version=${name#openLab-}
if [ "$name" = "$version" ] || [ -z "$version" ]; then
  echo "error: $dmg is not named openLab-<version>.dmg" >&2
  exit 1
fi

mnt=$(mktemp -d)
cleanup() {
  hdiutil detach "$mnt" >/dev/null 2>&1 || hdiutil detach -force "$mnt" >/dev/null 2>&1 || true
  rmdir "$mnt" 2>/dev/null || true
}
trap cleanup EXIT
hdiutil attach "$dmg" -readonly -nobrowse -noautoopen -mountpoint "$mnt" >/dev/null

fail() { echo "error: $dmg: $1" >&2; exit 1; }
[ -d "$mnt/openLab $version.app" ] || fail "no 'openLab $version.app'"
[ -x "$mnt/openLab $version.app/Contents/MacOS/openLab" ] || fail "the app has no executable"
{ [ -L "$mnt/Applications" ] && [ "$(readlink "$mnt/Applications")" = "/Applications" ]; } || fail "no Applications link to /Applications"
[ -s "$mnt/.background/background.tiff" ] || fail "no background picture (.background/background.tiff)"
[ ! -e "$mnt/LICENSE.txt" ] && [ ! -e "$mnt/THIRD-PARTY-NOTICES.txt" ] || fail "the licence texts must not be on the image"
extra=$(ls -A "$mnt" | grep -v -e '^\.background$' -e '^\.DS_Store$' -e '^Applications$' -e "^openLab $version\.app\$" -e '^\.fseventsd$' -e '^\.Trashes$' -e '^\.VolumeIcon\.icns$' || true)
[ -z "$extra" ] || fail "unexpected items on the image: $extra"
[ -s "$mnt/.DS_Store" ] || fail "no Finder window layout (.DS_Store)"
layout=$(python3 -I "$(dirname "$0")/dmg-layout.py" --check "$mnt/.DS_Store") || fail "the Finder window layout is unreadable"
case "$layout" in
  *"openLab $version.app"*Applications*"background yes"* | *Applications*"openLab $version.app"*"background yes"*) ;;
  *) fail "the layout does not place the app and the Applications link over the background ($layout)" ;;
esac
echo "check-dmg: $dmg ok"
