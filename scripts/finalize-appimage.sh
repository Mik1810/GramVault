#!/usr/bin/env bash
# Gives the AppImage Tauri built its published name (#60):
#   bash scripts/finalize-appimage.sh <AppImage built by Tauri> [output dir]
# Prints the path of target/appimage/gramvault-<version>-x86_64.AppImage (or
# in the output dir). AppImages name the architecture x86_64.
set -euo pipefail

built="${1:?usage: finalize-appimage.sh <AppImage> [output dir]}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
output="${2:-$root/target/appimage}"
version="$(node -p "require('$root/apps/desktop/tauri.conf.json').version")"

mkdir -p "$output"
image="$output/gramvault-${version}-x86_64.AppImage"
cp "$built" "$image"
chmod 0755 "$image"
echo "$image"
