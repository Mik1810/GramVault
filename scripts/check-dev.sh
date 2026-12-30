#!/usr/bin/env bash
# Run inside Linux/WSL; uses the repository's pinned toolchain and stable target.
set -euo pipefail
repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo_root"
scope=(--workspace)
if [[ $# -gt 1 || ( $# -eq 1 && ! "$1" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_-]*$ ) ]]; then
    printf 'Usage: bash scripts/check-dev.sh [package-name]\n' >&2
    exit 2
fi
if [[ $# -eq 1 ]]; then
    scope=(-p "$1")
fi
bash scripts/dev-wsl.sh fmt --all -- --check
bash scripts/dev-wsl.sh clippy --locked "${scope[@]}" --all-targets -- -D warnings
bash scripts/dev-wsl.sh test --locked "${scope[@]}"
if [[ $# -eq 0 ]]; then
    # As the packages ship it, without the developer tools.
    bash scripts/dev-wsl.sh clippy --locked -p gramvault-cli --no-default-features --all-targets -- -D warnings
    python3 -B -m unittest discover -s scripts -p test_verify_ci_bundle.py -v
fi
