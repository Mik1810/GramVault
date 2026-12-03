# What is GramVault?

GramVault is a desktop app for Windows that turns a private Telegram channel into an organized archive. You browse it like File Explorer: folders, search, trash, uploads and downloads. Your files stay in your own Telegram account; GramVault adds the organization a channel does not have.

::: info The app is in Italian for now
GramVault's interface is currently in Italian, and an English version is planned. In this guide every button and menu has its English name followed by the current Italian label in italics, for example **Upload file** *(Carica file)*.
:::

## Why

Many people already use a private Telegram channel as storage for PDFs, photos, archives and light backups. Telegram keeps them and makes them reachable from any device, but a channel is just a long list of messages in the order they were sent. There are no folders, nothing can be renamed or moved, and after a few hundred files finding something becomes tedious.

## How it works

GramVault keeps three things apart:

- **Your files** are uploaded to the channel as regular Telegram documents, byte for byte. You can still see and download them from any Telegram app.
- **The catalog** with folders, names and the state of every file lives in a small database on your PC. Browsing, sorting and search read only this catalog, which is why they are instant and also work offline.
- **The change log** goes to the channel too: every change (new folder, rename, move, trash and so on) becomes a small numbered control document, and every 500 changes GramVault saves a full copy of the catalog, called a checkpoint. From these, the catalog can be rebuilt on any PC.

A change counts only once Telegram has confirmed it. Until then it waits on your PC, survives a restart, and GramVault sends it as soon as it can.

## What it is not

- **Not a backup.** If you lose the Telegram account or the channel, you lose the files too. See [Backup and export](./backup).
- **Not end-to-end encrypted.** A private channel is regular Telegram cloud storage. See [Privacy](../privacy).
- **Not a network drive.** Files open as copies on your PC; editing a copy does not change the archive.
- **Not for several PCs at once.** One PC at a time edits an archive. See [New PC and recovery](./recovery).

Ready? Go to [Getting started](./getting-started).
