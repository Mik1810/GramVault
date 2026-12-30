#!/usr/bin/env bash
# Turns the .deb that Tauri builds into the GramVault package (#60):
#   - package name `gramvault` (Tauri derives `gram-vault` from the product
#     name, and has no option to choose it);
#   - each dependency listed once (Tauri adds WebKitGTK and GTK again);
#   - documentation, icons and the desktop entry readable but not executable.
#
#   bash scripts/finalize-deb.sh <tauri .deb> [output folder, default target/deb]
#
# Prints the path of target/deb/gramvault-<version>-<arch>.deb.
set -euo pipefail

input=${1:?usage: finalize-deb.sh <tauri .deb> [output folder]}
root=$(cd "$(dirname "$0")/.." && pwd)
output=${2:-$root/target/deb}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

dpkg-deb -R "$input" "$work/package"
control="$work/package/DEBIAN/control"
python3 - "$control" <<'PY'
import sys
path = sys.argv[1]
lines = open(path, encoding="utf-8").read().splitlines()
out = []
for line in lines:
    if line.startswith("Package: "):
        line = "Package: gramvault"
    elif line.startswith("Depends: "):
        seen, kept = set(), []
        for item in (part.strip() for part in line[len("Depends: "):].split(",")):
            if item and item not in seen:
                seen.add(item)
                kept.append(item)
        line = "Depends: " + ", ".join(kept)
    out.append(line)
open(path, "w", encoding="utf-8").write("\n".join(out) + "\n")
PY
find "$work/package/usr/share" -type f -exec chmod 0644 {} +
chmod 0644 "$work/package/usr/lib/gramvault/libtdjson.so"
chmod 0755 "$work/package/usr/bin/gramvault" "$work/package/usr/bin/gramvault-cli"

version=$(sed -n 's/^Version: //p' "$control")
arch=$(sed -n 's/^Architecture: //p' "$control")
mkdir -p "$output"
package="$output/gramvault-${version}-${arch}.deb"
dpkg-deb --root-owner-group -Zxz -b "$work/package" "$package" >/dev/null
echo "$package"
