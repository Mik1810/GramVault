# What's new in 1.12

The new things in GramVault 1.12, and where to find them; those of [1.11](#new-in-1-11) and [1.10](#new-in-1-10) are below. For every change, see the [changelog](https://github.com/Mik1810/GramVault/blob/main/CHANGELOG.md).

## Sign in with a QR code

Scan it with Telegram on your phone instead of typing your number.

[How to sign in](./getting-started#sign-in)

## A simpler first setup

One thing to do on each page, with what to press on my.telegram.org shown in small. Your channels appear with their photo and the date of the last message, and one click opens the archive.

<img class="shot" src="/images/setup-channels.png" alt="The channels you created, with the date of their last message">

[The setup, step by step](./getting-started#first-launch)

## Cancel an upload while its folder is being read

Dropped the wrong folder? Click **Cancel** in the notice or in **Transfers**. Files already on Telegram stay in the archive.

## New in 1.11

### New files from your Saved Messages, by themselves

Send a file to yourself on Telegram, and GramVault brings it into the archive without you choosing it. It is off at first: in **Settings**, **Account**, turn on **Import new files by itself**, below **Saved Messages**.

<img class="shot" src="/images/settings-account.png" alt="Settings, Account: the two switches of the Saved Messages">

[How it works](./uploading#new-files)

### A folder for what you import

Imported files now go into **Saved Messages**, always the first folder of the archive. You can choose another one with **Change**. The folders also have new icons: a sheet shows when there is something inside.

<img class="shot" src="/images/saved-folder.png" alt="The archive in the grid: the blue Saved Messages folder first, then full and empty folders">

### Commands for scripts

List, upload, download and export from a terminal or a scheduled task, with `gramvault-cli`. It comes with the Windows installer, the `.deb`, the AppImage and the Flatpak.

[How to use it](./command-line)

## New in 1.10

### Import from your Saved Messages

Bring the files you sent to yourself on Telegram into the archive, without looking for them one by one. The originals stay where they are.

It is off at first: turn on **Saved Messages** in **Settings**, **Account**, then choose **Upload**, **Saved Messages**.

<img class="shot" src="/images/import-saved.png" alt="Choosing files from the Saved Messages">

[How to import](./uploading#saved-messages)

### Archive check

See whether every file of the archive is still on Telegram and intact, when you ask or by itself every week or month. It is in **Settings**, **Maintenance**.

<img class="shot" src="/images/settings-maintenance.png" alt="Maintenance: the archive check, with its three rows">

[What it checks](./settings#archive-check)

### Proxy for Telegram

For networks that block Telegram: MTProto, SOCKS5 or HTTP, from a link or typed by hand. It is in **Settings**, **Account**, and also before you sign in.

<img class="shot" src="/images/proxy.png" alt="Adding a proxy for Telegram">

[How to set it up](./settings#proxy)

### Folder sizes

The list shows how much each folder holds, subfolders included; **Details** also says how many files. See [Files and folders](./files).

<img class="shot" src="/images/explorer.png" alt="The file list, with the size of each folder">

### Exports that go on by themselves

An export stopped halfway, because GramVault was closed or the drive was removed, goes on by itself when the archive is open again or the drive is back. See [Backup and export](./backup#export-the-archive).

### Clearer windows

- **Upload** is one button, with a menu for files, folders and the Saved Messages.
- [Two PCs wrote at the same time](./recovery#two-pcs-at-the-same-time), what a [sync](./sync) will change and the [earlier versions](./files#earlier-versions) of a file use the same kind of window. The first two can also show the files as a grid.
