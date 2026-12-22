#!/usr/bin/env bash
# Sets GramVault's version everywhere a release checks it: Cargo.toml
# (workspace.package), apps/desktop/tauri.conf.json, apps/desktop/package.json,
# apps/desktop/package-lock.json (top level and packages[""]) and Cargo.lock.
# Run in WSL from anywhere: bash scripts/set-version.sh 1.6.0
set -euo pipefail
new=${1:?usage: bash scripts/set-version.sh X.Y.Z}
[[ $new =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version: $new" >&2; exit 2; }
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
old=$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' Cargo.toml | head -1)
[[ -n $old ]] || { echo "workspace version not found in Cargo.toml" >&2; exit 1; }
[[ $old != "$new" ]] || { echo "already $new"; exit 0; }
sed -i "s/^version = \"$old\"$/version = \"$new\"/" Cargo.toml
python3 - "$old" "$new" <<'EOF'
import json, re, sys
old, new = sys.argv[1], sys.argv[2]
def edit(path, count):
    text = open(path, encoding='utf-8').read()
    found = text.count(f'"version": "{old}"')
    if found < count:
        sys.exit(f'{path}: expected {count} version fields with {old}, found {found}')
    text = text.replace(f'"version": "{old}"', f'"version": "{new}"', count)
    open(path, 'w', encoding='utf-8', newline='').write(text)
edit('apps/desktop/tauri.conf.json', 1)
edit('apps/desktop/package.json', 1)
edit('apps/desktop/package-lock.json', 2)
lock = json.load(open('apps/desktop/package-lock.json', encoding='utf-8'))
assert lock['version'] == new and lock['packages']['']['version'] == new, 'package-lock.json'
EOF
bash scripts/dev-wsl.sh metadata --format-version 1 >/dev/null
echo "$old -> $new"
git diff --stat -- Cargo.toml Cargo.lock apps/desktop/tauri.conf.json apps/desktop/package.json apps/desktop/package-lock.json
