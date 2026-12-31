---
name: gramvault-update-test
description: Test GramVault's in-app update for real - an older test MSI or AppImage updates itself to a newer signed one served from 127.0.0.1. Use before releasing changes to the updater, signing or installers.
---

# Real update test

Announce the plan first: it reinstalls the user's GramVault (MSI) or runs in WSL (AppImage), and the user must sign the newer package and accept UAC prompts.

**Builds.** Two versions below the latest public one (so the official MSI installs on top afterwards). Override only through a scratch config merged at build time, never in the repo:
`{"version":"1.4.1","plugins":{"updater":{"endpoints":["http://127.0.0.1:8765/latest.json"],"dangerousInsecureTransportProtocol":true}}}` (+ `"build":{"beforeBuildCommand":""}` on Linux).
- Windows: `node ../../scripts/prepare-msi.mjs`, then `npx tauri build --config tauri.msi.conf.json --config <scratch.json> --bundles msi -- --locked` in apps/desktop. In PowerShell 5.1 use `$ErrorActionPreference='Continue'` around native tools.
- Linux (WSL): frontend built on Windows first (`npm run build`), then `~/.cache/gramvault/tauri-cli/node_modules/.bin/tauri build --config tauri.appimage.conf.json --config <scratch.json> --bundles appimage -- --locked` with `CARGO_TARGET_DIR=~/.cache/gramvault/target-linux`, `GRAMVAULT_UNPINNED=1`, `GSTREAMER_PLUGINS_DIR` and `LINUXDEPLOY_EXCLUDED_LIBRARIES='libpulse*'` as in `scripts/build-appimage.mjs`, `RUSTUP_TOOLCHAIN` from rust-toolchain.toml, in a login shell (`bash -lc`, node via nvm).
- `touch apps/desktop/src/main.rs` before each build, or both builds carry the same binary. Check: the extracted executables must differ.

**Sign** (user, with the real keys): `cargo run -q -p gramvault-update-keys -- sign --keys "$env:USERPROFILE\.gramvault\update-keys.json" --version <new> <package>`. Then `... -- manifest --version <new> --base-url http://127.0.0.1:8765 --msi|--appimage <package> --out <dir>/latest.json`.

**Serve** latest.json and the package with a small Node server on 127.0.0.1:8765 that logs requests (Windows node for the MSI, WSL node for the AppImage).

**Run.**
- Windows: the user installs the old MSI (`msiexec /i`), opens GramVault, turns the check on if needed, clicks the notice, then Restart and update. Verify with the MsiInstaller events, the Uninstall registry version and Settings › About. Light's ICE validation also logs MsiInstaller "installation" events: they are not installs.
- WSL: copy the old AppImage under `~/`, keep `wsl -- sleep 1800` running, start it with `setsid -f <AppImage> > log 2>&1 < /dev/null`. WSLg windows belong to `C:\Program Files\WSL\msrdc.exe`; clicking them needs full-screen control. After the update check: one mount in `/proc/mounts`, no variable of the new process pointing to the old `/tmp/.mount_*`, Settings › About shows the new version.

**Clean up.** Quit with `--quit`, stop the server and the sleep, delete builds, signatures, latest.json, `%TEMP%\GramVault-*-updater-*`, `~/.cache/tauri_current_app*`, the test folder. On Windows the user then installs the current official MSI.
