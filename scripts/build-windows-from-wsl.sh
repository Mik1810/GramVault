#!/usr/bin/env bash
# Development-only cross build: Linux tools, already installed Microsoft libraries.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd -- "$repo_root"
: "${GRAMVAULT_MSVC_LIB:?Set the absolute WSL path to the installed MSVC lib/x64 directory}"
: "${GRAMVAULT_WINDOWS_SDK_LIB:?Set the absolute WSL path to the installed Windows SDK Lib/version directory}"
for directory in "$GRAMVAULT_MSVC_LIB" "$GRAMVAULT_WINDOWS_SDK_LIB/ucrt/x64" "$GRAMVAULT_WINDOWS_SDK_LIB/um/x64"; do
    if [[ "$directory" != /* || ! -d "$directory" ]]; then
        printf 'A required absolute library directory is missing.\n' >&2
        exit 2
    fi
done
if [[ $# -eq 0 ]]; then
    set -- build --locked --release -p gramvault-cli -p gramvault-tdlib-smoke
fi
case "$1" in
    build|check|clippy) ;;
    *) printf 'Only build, check and clippy are supported; Windows binaries are never run here.\n' >&2; exit 2 ;;
esac
for argument in "$@"; do
    case "$argument" in
        --target|--target=*) printf 'The Windows MSVC target is fixed by this script.\n' >&2; exit 2 ;;
    esac
done
toolchain=$(sed -n 's/^channel = "\([0-9.]*\)".*/\1/p' rust-toolchain.toml)
[[ -n "$toolchain" ]] || { printf 'Pinned Rust version missing.\n' >&2; exit 2; }
rustup_bin=$(command -v rustup || true)
if [[ -z "$rustup_bin" && -x "$HOME/.cargo/bin/rustup" ]]; then
    rustup_bin="$HOME/.cargo/bin/rustup"
fi
[[ -n "$rustup_bin" ]] || { printf 'Linux rustup is required.\n' >&2; exit 2; }
sysroot=$("$rustup_bin" run "$toolchain" rustc --print sysroot)
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$sysroot/lib/rustlib/x86_64-unknown-linux-gnu/bin/rust-lld"
[[ -x "$CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER" ]] || { printf 'Linux rust-lld missing.\n' >&2; exit 2; }
flags=('-L' "native=$GRAMVAULT_MSVC_LIB" '-L' "native=$GRAMVAULT_WINDOWS_SDK_LIB/ucrt/x64" '-L' "native=$GRAMVAULT_WINDOWS_SDK_LIB/um/x64")
if [[ -n "${RUSTFLAGS:-}" ]]; then
    printf 'Use CARGO_ENCODED_RUSTFLAGS instead of RUSTFLAGS to preserve arguments with spaces.\n' >&2
    exit 2
fi
printf -v library_flags '%s\x1f' "${flags[@]}"
library_flags=${library_flags%$'\x1f'}
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:+$CARGO_ENCODED_RUSTFLAGS$'\x1f'}$library_flags"
: "${CARGO_TARGET_DIR:=$repo_root/.local/target-windows-from-wsl}"
export CARGO_TARGET_DIR
export PATH="$(dirname -- "$rustup_bin"):$PATH"
cargo_command=$1
shift
exec "$rustup_bin" run "$toolchain" cargo "$cargo_command" --target x86_64-pc-windows-msvc "$@"
