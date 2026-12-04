#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo_root"
# Build output on the Linux file system: writing it through /mnt/c is many
# times slower. GRAMVAULT_LINUX_TARGET picks another place.
export CARGO_TARGET_DIR="${GRAMVAULT_LINUX_TARGET:-$HOME/.cache/gramvault/target-linux}"
if [[ $# -eq 0 ]]; then
    printf 'Usage: bash scripts/dev-wsl.sh <cargo arguments>\n' >&2
    exit 2
fi
toolchain=$(sed -n 's/^channel = "\([0-9.]*\)".*/\1/p' rust-toolchain.toml)
if [[ -z "$toolchain" ]]; then
    printf 'Pinned Rust toolchain missing.\n' >&2
    exit 1
fi
rustup_bin=$(command -v rustup || true)
if [[ -z "$rustup_bin" && -x "$HOME/.cargo/bin/rustup" ]]; then
    rustup_bin="$HOME/.cargo/bin/rustup"
fi
if [[ -z "$rustup_bin" ]]; then
    printf 'Install rustup for Linux in WSL before running this script.\n' >&2
    exit 1
fi
export PATH="$(dirname -- "$rustup_bin"):$PATH"
exec "$rustup_bin" run "$toolchain" cargo "$@"
