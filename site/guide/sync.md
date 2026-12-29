# Sync a folder

Copy a folder of your PC, such as Pictures or Documents, into the archive, and later copy only what changed. It goes one way, from the PC to the archive: when you ask, or by itself for the folders you choose.

## Add a folder

Open **Settings**, **Sync**, then **Add a folder**. Choose the folder on this PC and the folder in the archive that receives it; by default it is a folder with the same name. The choice applies to this PC and to the open archive.

## Sync now

**Sync now** compares the two folders and shows what would be uploaded: new and modified files, and the folders to create. Nothing is sent until you confirm. A modified file is uploaded again over the one in the archive.

The files are listed under their folder; the buttons at the top right switch between a list and a grid. Photos, videos and PDFs show a small picture, made from the file on this PC and not kept; the others show the icon of their type. The line under the title opens to show the skipped files, with the reason.

## Sync automatically

Open a folder's row and turn on **Sync automatically**. While GramVault is running, the folder is checked shortly after the archive opens and then every 15 minutes, and new and modified files are uploaded **without a preview**. It is off until you turn it on.

- If at least 20 files, and more than half of them, turn out modified at once, the folder **pauses** and asks you to look: it may be damage to the files rather than your work. **Review changes** shows them; confirming resumes.
- A file whose upload failed is tried again only once it changes, or with **Sync now**.
- Turning the switch off, or removing the folder, also stops a sync in progress: the few files already on their way still finish.
- Folders that copy into the same place in the archive, or one inside the other, cannot be synced automatically.
- If an automatic sync could not happen, the folder says why.
- A mark on the **Settings** button says that a sync is running or paused.

A modified file replaces the one in the archive. The earlier one stays among its [versions](./files#earlier-versions), and you can restore it.

## Renamed and moved files

A file you rename, or move to a folder the archive already has, is renamed or moved there without being uploaded again. This needs one earlier check of the folder, and works when its content matches exactly one file. In the other cases, such as a renamed folder, or a file both renamed and moved, the file is uploaded under its new place and the old one stays in the archive.

## Restored files

When you [restore an earlier version](./files#earlier-versions) of a synced file, the copy on the PC stays as it is. The PC where you restore does not upload the replaced content again, and the preview says so; syncing that file resumes when you change it. Another PC that syncs the same file does not know, and can upload its own copy again. If you rename the file on the PC after restoring, it is uploaded as a new file.

## What is never deleted

Syncing deletes nothing, on the PC or in the archive. A file you delete on the PC stays in the archive. A file you moved to the archive's Trash that is still on the PC is listed again, marked *was in the trash*.

## Choose what not to sync

Open a folder's row and, at **Do not sync**, select **Edit**. You can leave out subfolders of the synced folder, and file types such as `iso` or `tmp`, which apply in every subfolder. What is already in the archive stays there and is no longer updated while excluded; remove the exclusion and the next sync uploads what changed. Changing this stops a sync of that folder in progress: the few files already on their way still finish.

## Stop

**Stop** queues nothing more. The few files already on their way still finish, and the next sync picks up the rest.

## What is left out

Temporary, hidden and system files, links, files that are only online (as with OneDrive), files over the maximum size and names the archive cannot use are not copied. The result says which files were left out and why.

A file replaced by another with exactly the same size and modification time is seen as unchanged.

## Stop syncing a folder

In the folder's **…** menu, **Stop syncing** removes it from the list. The files stay where they are, on the PC and in the archive.
