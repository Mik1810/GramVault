# Downloading and opening

## Download

Select one or more files and click **Download**. GramVault downloads them one after another into your Downloads folder, or the folder you chose in [Settings](./settings#downloads).

Every download is checked against the file's SHA-256 fingerprint before it is saved: a damaged file is never shown as good. If a file with the same name is already in the destination folder, it is kept and the new copy gets a number.

## Open

Select a file and click **Open**, or double-click it. GramVault saves it into the download folder and opens it with the program the system associates with its type. If an intact copy saved by GramVault is already there, it opens that one without downloading again.

::: warning Copies do not sync back
The file that opens is a copy on your PC. Editing it does not change the archive. To keep your changes, upload the edited file again. On Windows, files opened from the [archive folders in File Explorer](./file-explorer) are different: your changes are uploaded as a new version.
:::

## While a download runs

Downloads run in the background: you can keep browsing, and you can queue more. [Transfers](./transfers) shows the download in progress and the ones waiting; you can remove a waiting download from the queue.

## Export the whole archive

**Export** copies the entire archive into a folder you choose, with a list of every file and its fingerprint. It is the way to keep an independent copy: see [Backup and export](./backup).
