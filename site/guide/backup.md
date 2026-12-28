# Backup and export

## GramVault is not a backup

Your files live in one place: your Telegram channel. The catalog and the checkpoints let GramVault rebuild the **organization** of the archive, but they are not a copy of your **files**. If you lose the Telegram account or the channel, the files are gone too.

Telegram also deletes accounts that stay inactive, with all their data: after 18 months by default. You can change the period in Telegram, under Settings, Privacy and Security.

## Export the archive

In **Settings**, **Archive**, under **Export the archive**, click **Choose the folder…**. GramVault copies the whole archive into it:

- every file, downloaded and checked against its SHA-256 fingerprint;
- the same folder structure as in GramVault;
- a list called `gramvault-export.json` with every file, its path and its fingerprint.

The export is a normal, readable folder, including when you export an encrypted archive. Names that Windows does not allow are adapted, and the change is written in the list. If the connection drops, the export waits and goes on when it is back. If you close GramVault, it resumes by itself the next time you open the archive. If the drive is disconnected, it waits and goes on when the drive is back.

It contains the archive as it was when the export began; files deleted for good in the meantime may be missing, and the final notice names them.

The export runs in the background. The same place shows its folder and how many files are written, and at the end how it went. **Cancel** stops it; the files already exported stay in the folder.

## A simple routine

1. Every now and then, export to a disk other than your PC's, such as an external drive.
2. Keep the exported folder and its `gramvault-export.json` together.
3. Repeat it from time to time into a new folder, and delete the old export only once the new one is complete.
