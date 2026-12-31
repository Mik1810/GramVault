# Project memory for agents

Facts and decisions that are not obvious from the code. One line each where possible; the linked doc is authoritative when they differ. Add an entry when a decision is made, fix or delete it when it changes.

## Decisions

- **No Playwright** (TEST-02, 2026-12-11): UI is checked in the real app; logic in pure `node --test` modules.
- **Checkpoint cadence #65** (2026-12-18): threshold = max(Settings slider, estimated checkpoint bytes / 40 KB). Pruning old checkpoints: switch off by default, keeps 2. The user's Wi-Fi is slower since 2026-12-18: timings are not comparable with earlier GV-26 measures.
- **Updates #82**: notice since 1.4.3; MSI and AppImage update from the app since 1.5.0. Hybrid signatures SLH-DSA + Ed25519, both required and tied to the version. Details: `docs/BUILD_WINDOWS.md#aggiornamenti-dallapp`.
- **Code signing #70**: no paid certificate; Windows trust comes from the Microsoft Store (full MSIX). Store product, IDs and package: `docs/BUILD_WINDOWS.md#il-pacchetto-per-il-microsoft-store` and `docs/PROJECT_STATUS.md`.
- **Microsoft Store versions** (2026-12-23): the Store gets only `X.Y.0` releases; patches (1.7.1) stay on GitHub and reach Store users with the next minor.
- **Encryption wording**: when encryption texts change, update the setup Welcome note, README and TELEGRAM_TERMS together.
- **Release notes**: every release shows the CHANGELOG section of its version; editing published release text needs the user's OK each time.
- **Saved Messages import** (2026-12-29): reading that chat is off by default; one switch in Settings, Account, with no confirmation. While it is off the driver refuses to read and the menu item is hidden; turning it off cancels the import, the file halfway included. Files are downloaded once for their fingerprint, then documents are copied by Telegram itself: the user declined removing the download. Originals are never touched. §3.3 (sponsored messages) reviewed and confirmed by the maintainer for this chat: `docs/TELEGRAM_TERMS.md`. Since 2026-12-30 a second switch, off by default and tied to the first, imports new files by itself into one archive, with notices only for errors. **Saved Messages** is always the first folder of the archive, blue with a bookmark; the other folders have our own icons (`FolderIcon.tsx`), with a sheet only when something is inside.
- **Proxy** (2026-12-28): only for Telegram, not for update checks; never a fallback to a direct connection by itself; saved encrypted, kept after a logout. Details: `docs/TDLIB_ADAPTER.md#proxy`.
- **Thumbnails**: never stored on the PC; they come from Telegram, or are made on the spot from local files.

## Secrets and accounts (no values here)

- Update signing: one key file (both secret keys, one password) kept by the user outside the repo with a backup; public keys in `packaging/update/public-keys.json`. GitHub secrets `GRAMVAULT_UPDATE_KEYS` (the whole JSON key file, starting with `"format": "gramvault-update-keys"`, not the public keys) and `GRAMVAULT_UPDATE_KEYS_PASSWORD`.
- File Explorer package certificate: secrets `EXPLORER_CERT_PFX`, `EXPLORER_CERT_PASSWORD`.
- Partner Center: individual account, publisher "GramVault". Emails to Microsoft are sent by the user. Deleting a product is irreversible: ask first.
- Never touch the user's university Microsoft/Azure account.

## Machine setup

- Smart App Control off since 2026-11-28 (the user's choice; never change it). Windows Sandbox fails to start here (2026-12-21) and blocks unsigned exes anyway.
- `gh` is installed on Windows since 2026-12-21 (logged in, keyring); use it from Git Bash when arguments carry quotes. The WSL `gh` still works too.
- Reading a live SQLite catalog from WSL fails (WAL across OSes): copy the db and its `-wal` first.
- WSL processes started by a `wsl …` command die when that command ends: start GUI apps with `setsid -f` and keep a `wsl -- sleep` session alive during a test.

## Real-channel tests

- Data root `.local/live-vault/data`, profile `d0516202-ff07-4a53-974d-d016d7457825` (session kept). Login only by the user in their own terminal; never ask for phone, code or password in chat.
- CLI broker: typed JSON to `request.json` (temp + rename), read `status.json`; after a restart run `list_channels` before `select_channel`.
- Authorized scope: the bootstrap channel, small synthetic files, no deletions. Anything more needs a fresh OK.
- WSL Ubuntu also holds a GramVault session (`~/.local/share/gramvault`, from 2026-12-03) used for Linux tests.

## Pitfalls already paid for

- CI "Rust (Windows)" builds without `desktop-ui`: UI-only code is dead code there (#52 broke CI for five commits).
- Cargo does not recompile when only a merged Tauri config (`--config`) changes, e.g. the version: `touch apps/desktop/src/main.rs` between test builds.
- XML comments cannot contain `--` (an `AppxManifest.xml` comment with `--quit` made makepri fail).
- `github-pages` environment must allow tags `v*.*.*`, or publishing a release cannot redeploy the site (fixed 2026-12-21).
- The 1.5.0 signing job failed because `GRAMVAULT_UPDATE_KEYS` held the public keys instead of the key file. The tool now says so, and `gramvault-update-keys check` / the *Update keys check* workflow verify the secrets before a release.
- AppImage media: never bundle `libpulse` (the 22.04 one leaves films still after a jump). Plugins are chosen in `scripts/appimage-media.mjs`; details in `docs/validation/STREAMING.md`.
- Tauri's AppImage restart passes the old image's environment and open files: GramVault relaunches it itself (`updater.rs`).
