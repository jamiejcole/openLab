#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Makes the release disk image from a built, verified openLab.app: <out>/openLab-<version>.dmg holding the app
# and a link to /Applications. The app inside is openLab.app, whatever its version: a new one takes the old
# one's place in /Applications, and the Dock and Finder's Open With say openLab. Its version is in About openLab.
# The licence texts stay inside the app (Resources); the app's Help menu shows them.
# The Finder window (icon view, app and Applications link side by side, a background picture with an arrow
# between them) comes from a .DS_Store that dmg-layout.py writes into the image, so no Finder session is needed
# (CI has none). The picture is drawn by dmg-background.swift and kept in the hidden .background folder.
set -euo pipefail

app="${1:?usage: make-dmg.sh <openLab.app> <out dir>}"
out="${2:?usage: make-dmg.sh <openLab.app> <out dir>}"

"$(dirname "$0")/verify-bundle.sh" "$app"
version=$(/usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" "$app/Contents/Info.plist")
stage=$(mktemp -d)
art=$(mktemp -d)
trap 'rm -rf "$stage" "$art"' EXIT
# ditto keeps the signature's extended attributes and symlinks.
ditto "$app" "$stage/openLab.app"
ln -s /Applications "$stage/Applications"
mkdir "$stage/.background"
swift "$(dirname "$0")/dmg-background.swift" "$art"
# One TIFF with both densities: Finder picks the 2x picture on a Retina screen.
tiffutil -cathidpicheck "$art/background.png" "$art/background@2x.png" -out "$stage/.background/background.tiff" >/dev/null
rm -rf "$art"
codesign --verify --deep --strict "$stage/openLab.app"
dmg="$out/openLab-$version.dmg"
volname="openLab $version"
python3 -I "$(dirname "$0")/dmg-layout.py" "$stage/.DS_Store" "openLab.app" "$volname"

# On CI runners hdiutil fails now and then with "Resource busy" while the system still holds the image or the
# folder (run 44368937589); only that failure is tried again, up to three times. Any other failure stops here.
# Not -quiet, so a failure shows its reason.
hdiutil_retry() {
  local attempt=1 result
  while :; do
    if result=$(hdiutil "$@" 2>&1); then
      printf '%s\n' "$result"
      return 0
    fi
    printf '%s\n' "$result" >&2
    case "$result" in
      *"Resource busy"*) [ "$attempt" -lt 3 ] || return 1 ;;
      *) return 1 ;;
    esac
    attempt=$((attempt + 1))
    echo "make-dmg: hdiutil was busy; trying again ($attempt of 3)" >&2
    sleep 5
  done
}

rm -f "$dmg"
# -ov: a busy attempt that left a part-written image does not make the retry fail with "File exists".
hdiutil_retry create -ov -volname "$volname" -srcfolder "$stage" -fs HFS+ -format UDZO "$dmg"
hdiutil verify "$dmg"
"$(dirname "$0")/check-dmg.sh" "$dmg"
echo "make-dmg: $dmg"
