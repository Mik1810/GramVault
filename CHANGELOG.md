# Changelog

All notable changes to GramVault are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions are published on the [Releases page](https://github.com/Mik1810/GramVault/releases).

## [Unreleased]

### Added

- **New versions:** once a day GramVault asks GitHub for the latest published version and shows a notice with a button to the Releases page when there is a newer one. Nothing is downloaded or installed by itself; the check can be turned off in Settings.

## [0.3.0] - 2026-12-04

### Added

- **Flatpak** for any Linux distribution with Flatpak, released next to the `.deb` and the AppImage. It runs in a sandbox with access to the network, the system keyring and the Downloads folder; other files go through the system's file picker.
- **Linux:** GramVault follows the network through NetworkManager, as it does on Windows: when the connection comes back, transfers resume at once instead of waiting for Telegram's own retry.

### Fixed

- **Linux:** files picked or dropped from a folder reached through a symbolic link (as on Fedora Silverblue, where `/home` is one) upload instead of failing with "it changed while being prepared".

## [0.2.1] - 2026-12-04

### Added

- **AppImage** for Linux distributions other than Ubuntu and Debian, with glibc 2.35 or newer (Fedora, Arch, openSUSE and others), released next to the `.deb`.

### Changed

- Copies marked "To check" are verified in the background as soon as the archive is open, in small batches, until none is left; opening the archive no longer waits for them.
- The program is now called `gramvault` (`gramvault.exe` on Windows, `/usr/bin/gramvault` on Linux).

### Fixed

- At launch the window opens dark and goes straight to the saved archive, without an empty frame or a series of loading screens, and never shows the archive choice for an instant.

## [0.2.0] - 2026-12-04

### Added

- **Linux:** a `.deb` package for Ubuntu 22.04, Debian 12 and later (x86_64), released next to the MSI. Session and credentials are protected with a key in the system keyring (GNOME Keyring, KWallet); without a keyring GramVault saves nothing rather than saving it unprotected. Files are picked with the desktop's own file picker.
- **English interface.** GramVault speaks English and Italian, starts in the language of the system and can be switched on the Welcome page of the setup or in Settings. Dates, numbers and sorting follow the chosen language.
- **Error details:** every error explains what to do and has a closed Details box with a code and a technical note, and a Copy button for reports.
- **About** card in Settings with the version, the Telegram notice, the license and links to the guide, the privacy page, the source code and the third-party notices.
- Guide website in English at [mik1810.github.io/GramVault](https://mik1810.github.io/GramVault/), with getting started, everyday use, settings, storage, backup, recovery and privacy pages.

### Changed

- The archive switcher at the top of the folder tree is the only place to open another archive or create a new one, with a small New archive window.
- The description of a new archive's channel is written in the chosen language.
- The README is rewritten for users, in English.

## [0.1.1] - 2026-12-02

### Fixed

- Installer: the license page shows whole paragraphs with even spacing, instead of broken lines and double gaps.

### Changed

- Releases no longer attach a `SHA256SUMS.txt` file or list checksums in the notes: GitHub shows the SHA-256 of every asset, and the build provenance attestation stays.

## [0.1.0] - 2026-12-02

First pre-release.

### Added

- **Installer:** a per-machine MSI for Windows 10 and 11 with the pinned TDLib libraries, the license and the third-party notices.
- **First-launch setup** in five steps: welcome notes, the user's own Telegram API credentials (encrypted with Windows DPAPI), sign-in with code and two-step password, creating or choosing the archive, ready.
- **File explorer:** folders, folder tree, address bar, columns sorted by the catalog, details pane, multiple selection, keyboard shortcuts and a list that stays smooth with 100,000 files.
- **Upload** by drag and drop or with Upload file and Upload folder, with SHA-256 fingerprints, deduplication of identical content and resumable folder imports.
- **Download and open** with verification against the fingerprint, a 1 GB cache of verified files and a queue of downloads.
- **Rename, move, trash and restore**, also for whole folders, as resumable jobs; optional permanent deletion from the channel.
- **Search** by name prefix across the whole archive, also offline.
- **Transfers page** with the state of every pending change, retry and cancel, and resumption after a restart.
- **Recovery:** every change is recorded in the channel; the catalog can be rebuilt on a new PC from the latest checkpoint and the changes after it.
- **Automatic checkpoints** every 500 changes by default, adjustable in Settings.
- **Channel check** after every reconnection, with a readable report.
- **Export** of the whole archive to a folder with a verifiable manifest.
- **Settings:** download folder, disk space, permanent deletion, checkpoints, account and channel, maintenance tools.
- **Window** that adapts like File Explorer at any width and display scale.

### Notes

- Files are stored in the user's own Telegram channel without end-to-end encryption.
- Files larger than 2,000 MiB are refused.
- One PC at a time can edit an archive.
- The interface is in Italian; an English version is planned.

[Unreleased]: https://github.com/Mik1810/GramVault/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/Mik1810/GramVault/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Mik1810/GramVault/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Mik1810/GramVault/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/Mik1810/GramVault/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Mik1810/GramVault/releases/tag/v0.1.0
