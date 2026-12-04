# Storage used

## On Telegram

Each file becomes one document in your channel, only once even if you upload it several times. Telegram states no limit on total storage; the limit is per file: 2 GB, or 4 GB with Telegram Premium. GramVault currently accepts files up to 2,000 MiB and refuses larger ones instead of splitting them.

Next to your files, the channel holds small GramVault control documents:

| Document | Size |
| --- | --- |
| One per change (new folder, rename, move, trash and so on) | about 0.5 to 1 KB |
| A checkpoint every 500 changes, by default | about 0.5 KB per item: 5 MB for 10,000 files |

::: warning Leave them in the channel
The control documents are what rebuilds the archive on another PC. Do not delete them, and do not post your own messages in the archive's channel: a foreign message does not break the archive, but it makes rebuilding it slower.
:::

## On your PC

Everything lives in `%LOCALAPPDATA%\GramVault` on Windows and in `~/.local/share/gramvault` on Linux (with the Flatpak, `~/.var/app/io.github.Mik1810.GramVault/data/gramvault`).

| What | Space |
| --- | --- |
| Catalog: folders, names and states | about 1 MB per 1,000 items |
| Downloaded and verified files, reopened without downloading again | up to 1 GB; the least recently used go first |
| Telegram's temporary copies | about 256 MB, trimmed every 10 minutes; **Free up space** in [Settings](./settings#disk-space) empties them |
| Working copy of a file being uploaded | as large as the file, only until Telegram confirms it |

Before an upload, GramVault checks that there is enough free space for the working copy: at least as much as the file.

Files you download go to your Downloads folder, or the one chosen in Settings, and they are yours: GramVault does not touch them. The installed app takes about 60 MB.
