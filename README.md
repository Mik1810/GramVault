<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/banner-dark.png">
    <img src="docs/images/banner-light.png" alt="GramVault" width="330">
  </picture>
</p>

<p align="center">
  A file explorer for your files on Telegram.<br>
  Folders, search, trash and transfers on top of a private channel of your own account.
</p>

<p align="center">
  <a href="https://github.com/Mik1810/GramVault/releases"><img src="https://img.shields.io/github/v/release/Mik1810/GramVault?include_prereleases&label=release&color=4cc2ff" alt="Latest release"></a>
</p>

<p align="center">
  <a href="https://apps.microsoft.com/detail/9N2B5MHZ2V0S">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="https://get.microsoft.com/images/en-us%20light.svg">
      <img src="https://get.microsoft.com/images/en-us%20dark.svg" alt="Download from the Microsoft Store" width="180">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://mik1810.github.io/GramVault/"><b>Guide</b></a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="#getting-started"><b>Getting started</b></a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="#features"><b>Features</b></a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="#storage-used"><b>Storage</b></a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="#privacy"><b>Privacy</b></a>
</p>

<br>

<p align="center">
  <img src="docs/images/readme-upload.gif" alt="Dragging a PDF into GramVault: the upload progress, then the file confirmed on the channel" width="820">
</p>

GramVault turns a private Telegram channel into an organized archive that works like the file explorer of your PC. Your files stay in your own Telegram account; GramVault adds the organization a channel does not have.

## Why

Many people already use a private Telegram channel as storage for PDFs, photos, archives and light backups. Telegram keeps them and makes them reachable from any device, but a channel is just a long list of messages in the order they were sent. There are no folders, nothing can be renamed or moved, and after a few hundred files finding something becomes tedious.

GramVault puts a real file system on top of that channel:

- files are uploaded as Telegram documents and recovered **byte for byte**, with optional encryption for new archives;
- folders, names and moves live in a catalog on your PC, so browsing is instant even with tens of thousands of files;
- every change is also recorded in the channel, so the archive **can be rebuilt on another PC**. Encrypted archives require the password or recovery key.

## Features

| | |
| --- | --- |
| 📁 **Folders** | Nested folders, address bar, folder tree and columns for name, type, size and date |
| ⬆️ **Upload** | Drag files and whole folders into the window, or pick them with Upload |
| 📥 **Import from Telegram** | Bring the files of your Saved Messages into the archive, in the background, or let the new ones come in by themselves; the originals stay where they are. Off until you turn it on |
| 🔄 **Sync a folder** | Copy the new and modified files of a folder of your PC into the archive, after seeing what changes or by itself while GramVault runs, leaving out the subfolders and extensions you choose; nothing is ever deleted |
| ⬇️ **Download and open** | Download one or more files, or open them directly with their associated program |
| 🎬 **Watch and listen** | Play films and music from the archive without downloading them first (Windows, and Linux with the .deb or the Flatpak) |
| ✏️ **Reorganize** | Rename and move without uploading anything again: only the catalog changes |
| 🔎 **Search** | Instant search by name prefix across the whole archive |
| ♻️ **No duplicates** | The same content uploaded twice takes space on Telegram only once |
| 🗑️ **Trash** | Delete and restore; permanent deletion from the channel is an option you turn on |
| 🔁 **New PC** | Connect to the same channel from a new PC and find folders and names as they were |
| 🔐 **Encrypted archives** | Encrypt files, names and catalog changes on your PC before uploading |
| 🕘 **Earlier versions** | List the versions of a file, restore one without uploading it again or download a copy |
| ⌨️ **Command line** | List, upload, download and export from scripts, with [`gramvault-cli`](https://mik1810.github.io/GramVault/guide/command-line) |
| 📋 **Transfers** | Queue with progress and estimated time; resumes after the app is closed or the PC restarts |
| 📶 **Offline** | Browse and search the archive without a connection; uploading, downloading and editing need the network |
| 🌐 **Languages** | English and Italian; it starts in the language of the system and you can change it in Settings |
| 🐧 **Windows and Linux** | An installer for Windows 10 and 11, a .deb for Ubuntu 22.04, Debian 12 and later, an AppImage and a Flatpak for other distributions |

## Getting started

1. **Get GramVault** from the Microsoft Store (Windows) or from [Releases](https://github.com/Mik1810/GramVault/releases).
   - **Windows 10 and 11, [Microsoft Store](https://apps.microsoft.com/detail/9N2B5MHZ2V0S):** Microsoft signs the package, so SmartScreen does not warn, and the Store keeps it up to date. It gets the releases that add features (1.7.0, 1.8.0); small fixes in between are on GitHub until the next one. Install either this or the installer below, not both.
   - **Windows 10 and 11, installer:** `gramvault-<version>-x64.msi`. Open it: it installs GramVault for every user of the PC and asks once for administrator rights. The package is not signed, so Windows SmartScreen may warn about an unknown publisher; see [Verify the package](#verify-the-package).
   - **Linux** (Ubuntu 22.04, Debian 12 or later, and derivatives): `gramvault-<version>-amd64.deb`. Install it with `sudo apt install ./gramvault-<version>-amd64.deb`. A system keyring, such as GNOME Keyring or KWallet, protects your session and credentials.
   - **Other Linux distributions** (glibc 2.35 or newer, such as Fedora, Arch or openSUSE): `gramvault-<version>-x86_64.AppImage`. Make it executable with `chmod +x gramvault-<version>-x86_64.AppImage` and run it. It needs FUSE, present on most desktops, and a system keyring.
   - **Flatpak** (any distribution with Flatpak): `gramvault-<version>-x86_64.flatpak`. Install it with `flatpak install --user ./gramvault-<version>-x86_64.flatpak`, which also fetches the GNOME runtime from Flathub, and start it from the applications menu. It needs a system keyring too.
2. **Follow the setup.** On first launch GramVault walks you through it, one thing to do on each page: your Telegram codes, the sign-in and the archive.

   <img src="docs/images/readme-setup-welcome.png" alt="First-launch setup" width="720">

3. **API credentials.** Telegram asks every app that uses its API for an `api_id` and an `api_hash`. They are free and personal: you create them once on [my.telegram.org](https://my.telegram.org), under "Development Tools", and the setup shows you what to press there. GramVault ships no credentials of its own.
4. **Sign in** by scanning the QR code on the page with Telegram on your phone, or with your phone number and the code Telegram sends to your app. If you use two-step verification, GramVault then asks for its password. The session stays on your PC, so you do not sign in again after a restart.
5. **Archive.** Create a new one, in a private channel just for GramVault and encrypted if you want, or open one you already have. An empty channel of yours can become an archive too.

   <img src="docs/images/readme-setup-archive.png" alt="Choosing the archive" width="720">

From then on, drag files and folders into the window. On later launches GramVault reopens the archive by itself. The [full guide](https://mik1810.github.io/GramVault/guide/) covers everyday use, settings, backup and moving to a new PC.

## Storage used

### On Telegram

Each file is stored in your channel only once, even if you upload it several times. Telegram states no limit on total storage; the limit is per file: 2 GB, or 4 GB with Telegram Premium. GramVault stores files up to 2,000 MiB in one document and splits larger files into parts of 1,900 MiB (up to 999 parts, about 1.85 TB). In encrypted archives, each part is encrypted separately. You can [decrypt the parts and join them in order](https://mik1810.github.io/GramVault/guide/encryption#decrypt-a-file-without-gramvault). GramVault 1.1.0 and earlier show an archive holding a file in parts read-only: update every PC that uses it.

Next to your files the channel holds small GramVault control documents:

- one per change (new folder, rename, move, trash and so on), about 0.5 to 1 KB each;
- a checkpoint every 500 changes, a copy of the catalog that makes recovery on another PC fast: about 0.5 KB per item, for example 5 MB for 10,000 files.

> [!IMPORTANT]
> Do not delete the control documents: they are what rebuilds the archive.

### On your PC

Everything lives in `%LOCALAPPDATA%\GramVault` on Windows and in `~/.local/share/gramvault` on Linux (with the Flatpak, `~/.var/app/io.github.Mik1810.GramVault/data/gramvault`).

| What | Space |
| --- | --- |
| Catalog (folders, names, state) | about 1 MB per 1,000 items |
| A film or music playing | what has arrived so far, up to the whole file; deleted when you close it |
| Telegram's temporary copies | about 256 MB, cleaned every 10 minutes; "Free up space" in Settings empties them |
| Working copy of a file being uploaded | as large as the file, only until Telegram confirms it; free space at least equal to the file is needed |

Downloaded files go to your Downloads folder, or the one you choose in Settings, and they are yours: GramVault does not touch them. The installed app takes about 60 MB; the AppImage, which carries its own system libraries and decoders, about 160 MB.

## Privacy

GramVault has no servers of its own. It collects no statistics, sends no telemetry and receives no data: it talks to Telegram, from your PC. Only if you turn on the check for new versions, it also asks GitHub at each launch whether a newer version is out, and downloads it from GitHub when you choose to install it.

- **What goes to Telegram:** your files and the documents that track the structure of the archive. If you turn on encryption when creating the archive, GramVault encrypts both before sending them to your private channel.
- **What it reads on Telegram:** the archive's channel. Your Saved Messages are not read unless you turn that on in Settings, Account; then only when you open **Upload**, **Saved Messages**, and to bring in the files you chose there. A second switch, also off, imports the new files by itself: then that chat is also read while the archive is open.
- **What stays on your PC:** the catalog, the Telegram session, your API credentials and the copies of downloaded files. Session and credentials are encrypted for your user account, by Windows or on Linux with the system keyring, so another user or another PC cannot read them.
- **Your own sign-out:** "Sign out of Telegram" in Settings ends the session on this PC. Uninstalling GramVault deletes neither the data folder nor the files in the channel (a copy from the Microsoft Store, on a PC that never had the installer, keeps its data folder inside the app, and Windows deletes it with the app); to remove everything from the PC, also delete `%LOCALAPPDATA%\GramVault` (on Linux `~/.local/share/gramvault`; the Flatpak removes its own folder with `flatpak uninstall --delete-data io.github.Mik1810.GramVault`).
- **Logs:** GramVault keeps a local technical log of archive steps, without file names or contents. It leaves the PC only if you attach it to a report yourself.

> [!WARNING]
> **Encrypted archives.** Turn on the encryption when you create the archive and save the recovery key outside the archive. See [Encrypted archives](https://mik1810.github.io/GramVault/guide/encryption).
>
> **Inactive accounts.** Telegram deletes accounts that stay inactive, with all their data and therefore the channel too: after 18 months by default. You can change the period in Telegram under Settings, Privacy and Security. This is Telegram's rule, not GramVault's.

## Good to know

- **It is not a backup.** If you lose the Telegram account or the channel, you lose the files too. Keep an independent copy of what matters; GramVault can export the whole archive to a folder, with a verifiable list. A synced folder copies when you press **Sync now**, or while GramVault runs if you turn on automatic sync, and replaces a file you modified.
- **One PC at a time edits an archive.** You can open it from another PC, but not edit it from two PCs together.
- **It is not a network drive.** Files open as copies: if you edit one, upload it again.
- **Do not write in the channel by hand.** A foreign message does not break the archive, but it makes rebuilding it slower.

## Verify the package

Every package is built by GitHub Actions from this repository, and GitHub records its origin. With the [GitHub CLI](https://cli.github.com/) you can check it before opening it:

```
gh attestation verify gramvault-<version>-x64.msi -R Mik1810/GramVault
gh attestation verify gramvault-<version>-amd64.deb -R Mik1810/GramVault
gh attestation verify gramvault-<version>-x86_64.AppImage -R Mik1810/GramVault
gh attestation verify gramvault-<version>-x86_64.flatpak -R Mik1810/GramVault
```

The SHA-256 of each file is shown next to the file on the release page.

## Help

- **Something does not work?** [Common problems](https://mik1810.github.io/GramVault/guide/troubleshooting) covers SmartScreen, the Linux keyring, the AppImage and the Flatpak; [New PC and recovery](https://mik1810.github.io/GramVault/guide/recovery) covers the archive itself.
- **Found a bug?** Open an [issue](https://github.com/Mik1810/GramVault/issues) and paste the error's Details. Issues are public: never include phone numbers, codes or API credentials.
- **Found a security problem?** Report it privately, as the [security policy](SECURITY.md) explains.

## License

GramVault is free software, released under the [GNU Affero General Public License v3.0 or later](LICENSE). You can use, study, modify and redistribute it; whoever distributes a modified version, including as a network service, must publish its source code under the same license. The licenses of the bundled components are listed in `THIRD_PARTY_NOTICES.txt`, installed with the app.

---

<p align="center"><sub><i>GramVault uses the Telegram API and is an independent project: it is not affiliated with, endorsed or sponsored by Telegram. Using it means accepting the <a href="https://core.telegram.org/api/terms">Telegram API Terms of Service</a> and the <a href="https://telegram.org/tos">Telegram Terms of Service</a>. Telegram is a trademark of its respective owners.</i></sub></p>
