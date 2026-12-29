# What is GramVault?

GramVault is a desktop app for Windows and Linux that turns a private Telegram channel into an organized archive. You browse it like the file explorer of your PC: folders, search, trash, uploads and downloads. Your files stay in your own Telegram account; GramVault adds the organization a channel does not have.

::: info English and Italian
GramVault speaks English and Italian. It starts in the language of the system, and you can change it on the Welcome page of the setup or in **Settings**. This guide uses the English names of buttons and menus.
:::

## At a glance

| | |
| --- | --- |
| **Runs on** | Windows 10 and 11, and Linux (`.deb`, AppImage, Flatpak), 64-bit |
| **Your files** | In a private channel of your own Telegram account |
| **Folders and search** | In a catalog on your PC: instant, also offline |
| **Video and music** | They play in the app while they arrive from Telegram: see [Watch and listen](./downloading#watch-and-listen) |
| **Encryption** | Optional, per archive, before upload |
| **Servers** | None: GramVault talks to Telegram, and to GitHub only for new versions if you turn it on |
| **Price** | Free and open source (AGPL-3.0) |

## Why

Many people already use a private Telegram channel as storage for PDFs, photos, archives and light backups. Telegram keeps them and makes them reachable from any device, but a channel is just a long list of messages in the order they were sent. There are no folders, nothing can be renamed or moved, and after a few hundred files finding something becomes tedious.

## How it works

GramVault keeps three things apart:

- **Your files** are uploaded as Telegram documents. In an [encrypted archive](./encryption), GramVault encrypts each file on your PC before uploading it.
- **The catalog** with folders, names and the state of every file lives in a small database on your PC. Browsing, sorting and search read only this catalog, which is why they are instant and also work offline.
- **The change log** goes to the channel too: every change (new folder, rename, move, trash and so on) becomes a small numbered control document, and every 500 changes GramVault saves a full copy of the catalog, called a checkpoint. From these, the catalog can be rebuilt on any PC.

A change counts only once Telegram has confirmed it. Until then it waits on your PC, survives a restart, and GramVault sends it as soon as it can.

## What it is not

- **Not a backup.** If you lose the Telegram account or the channel, you lose the files too. See [Backup and export](./backup).
- **Not a network drive.** Files open as copies on your PC; editing a copy does not change the archive.
- **Not a sync service.** Two PCs can use the same archive, but they do not merge their changes: when both write at the same moment, the change that reaches Telegram first wins and the other PC realigns. See [Two PCs at the same time](./recovery#two-pcs-at-the-same-time).

Ready? Go to [Getting started](./getting-started).
