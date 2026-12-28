# Backup and export

## GramVault is not a backup

Your files live in one place: your Telegram channel. The catalog and the checkpoints let GramVault rebuild the **organization** of the archive, but they are not a copy of your **files**. If you lose the Telegram account or the channel, the files are gone too.

Telegram also deletes accounts that stay inactive, with all their data: after 18 months by default. You can change the period in Telegram, under Settings, Privacy and Security.

## Export the archive

**Export** in the toolbar copies the whole archive into a folder you choose:

- every file, downloaded and checked against its SHA-256 fingerprint;
- the same folder structure as in GramVault;
- a list called `gramvault-export.json` with every file, its path and its fingerprint.

The export is a normal, readable folder, including when you export an encrypted archive. Names that Windows does not allow are adapted, and the change is written in the list. If the connection drops, the export waits and goes on when it is back, as long as GramVault stays open. If you close GramVault, start a new export.

The export runs in the background; [Transfers](./transfers) shows its progress.

## A simple routine

1. Every now and then, export to a disk other than your PC's, such as an external drive.
2. Keep the exported folder and its `gramvault-export.json` together.
3. Repeat it from time to time into a new folder, and delete the old export only once the new one is complete.
