#!/usr/bin/env bash
# Builds the GramVault Flatpak bundle from a verified .deb (#60):
#   bash scripts/build-flatpak.sh <gramvault-*.deb | extracted-deb-dir> <output-dir>
# Extracts the .deb into target/flatpak/deb (a folder is taken as already
# extracted, for systems without dpkg-deb), builds the manifest in
# packaging/flatpak with flatpak-builder (the GNOME runtime and SDK come from
# Flathub when missing) and exports gramvault-<version>-x86_64.flatpak, whose
# path it prints. FLATPAK_WORK moves the build and state folders elsewhere
# (they need a Linux file system, not /mnt/c).
set -euo pipefail
input=$(realpath "${1:?usage: build-flatpak.sh <deb> <output-dir>}")
out=${2:?usage: build-flatpak.sh <deb> <output-dir>}
root=$(cd "$(dirname "$0")/.." && pwd)
app=io.github.Mik1810.GramVault
version=$(sed -n 's/^  "version": "\([^"]*\)",$/\1/p' "$root/apps/desktop/tauri.conf.json")
[ -n "$version" ] || { echo "no version in tauri.conf.json" >&2; exit 1; }
work=${FLATPAK_WORK:-$root/target/flatpak}

staged="$root/target/flatpak/deb"
mkdir -p "$work" "$out"
if [ -d "$input" ]; then
  [ "$input" = "$(realpath -m "$staged")" ] || { rm -rf "$staged"; mkdir -p "$staged"; cp -a "$input/." "$staged/"; }
else
  rm -rf "$staged"
  mkdir -p "$staged"
  dpkg-deb -x "$input" "$staged"
fi
[ -x "$staged/usr/bin/gramvault" ] || { echo "$input has no usr/bin/gramvault" >&2; exit 1; }

flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo >&2
# The GNOME runtime and SDK of the manifest. Flathub's static deltas
# sometimes answer 503: whole objects instead, and a few attempts.
branch=$(sed -n "s/^runtime-version: '\([^']*\)'$/\1/p" "$root/packaging/flatpak/$app.yml")
for attempt in 1 2 3; do
  if flatpak install --user -y --noninteractive --no-static-deltas flathub \
    "org.gnome.Platform//$branch" "org.gnome.Sdk//$branch" >&2; then
    break
  fi
  [ "$attempt" -lt 3 ] || { echo "could not install the GNOME $branch runtime from Flathub" >&2; exit 1; }
  sleep 30
done
flatpak-builder --user --force-clean --disable-rofiles-fuse \
  --state-dir="$work/state" --repo="$work/repo" "$work/build" \
  "$root/packaging/flatpak/$app.yml" >&2
bundle="$out/gramvault-$version-x86_64.flatpak"
# Installing the bundle fetches the GNOME runtime from Flathub.
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
  "$work/repo" "$bundle" "$app" >&2
chmod 0644 "$bundle"
realpath "$bundle"
