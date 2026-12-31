# Downloading, opening and watching

## Download

Select one or more files and click **Download**. GramVault downloads them one after another into your Downloads folder, or the folder you chose in [Settings](./settings#downloads).

Every download is checked against the file's SHA-256 fingerprint before it is saved: a damaged file is never shown as good. If a file with the same name is already in the destination folder, it is kept and the new copy gets a number.

If adding the number would make the local name too long, GramVault shortens the new copy's name and keeps its extension whenever it fits. The archive keeps the original name.

## Open

Select a file and click **Open**, or double-click it. GramVault saves it into the download folder and opens it with the program the system associates with its type. When a copy is already there, GramVault checks it against the fingerprint every time, for files up to 1 GB, and reuses it if it matches. For larger files it reuses an unchanged copy (same size and dates) at once, so opening does not wait for a long check; **Download** always checks the whole file.

::: warning Copies do not sync back
The file that opens is a copy on your PC. Editing it does not change the archive. To keep your changes, upload the edited file again. On Windows, files opened from the [archive folders in File Explorer](./file-explorer) are different: your changes are uploaded as a new version.
:::

## Watch and listen

Select a video or a piece of music: the Details pane shows **Watch** or **Listen**. It starts while the file is still arriving from Telegram, and you can jump to any point. **Maximize** gives a film the whole window. It works with files stored in parts and with encrypted archives too.

<img class="shot" src="/images/player.png" alt="A video playing in the Details pane">

What arrives is kept only while the file is open here, and deleted when you close it or choose another file. To keep the film, use **Download**. If the PC is switched off or GramVault stops suddenly, the leftovers go the next time you open that archive with a connection.

It plays what the system can play: usually MP4 with H.264, WebM, MP3, M4A, FLAC and WAV. For the other formats, such as AVI, download the file and open it with your player.

::: info On Linux
- With the `.deb`, films and AAC music need `gstreamer1.0-libav`, which `apt` normally installs along with GramVault. Without it, the pane says so.
- The Flatpak brings its own decoders. Its sound permission also covers the microphone, because Flatpak has none for playing alone: GramVault never records.
- The AppImage brings its own decoders too, since version 1.11.1. Earlier ones offer only **Download**.
:::

## While a download runs

Downloads run in the background: you can keep browsing, and you can queue more. [Transfers](./transfers) shows the download in progress and the ones waiting; you can cancel either. Cancelling the one in progress deletes the part already downloaded.

The queue stays on this PC. If you quit GramVault or switch archives, downloads resume when you reopen the same archive with a connection. For a file stored in parts, GramVault keeps the parts it has finished and verified, then resumes at the next one.

Large files stored in parts are normally assembled in a temporary file in your download folder. GramVault gives it the final name after checking the whole file. Keep the temporary file if you want to resume. If the destination drive is disconnected, reconnect it at the same path to continue.

## Export the whole archive

**Download** takes the files you select. To copy the entire archive, folders included, use **Export the archive** in Settings, **Archive**: it writes everything into a folder you choose, with a list of every file and its fingerprint. It is the way to keep an independent copy: see [Backup and export](./backup).
