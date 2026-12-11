# Settings

Open **Settings** at the bottom of the folder tree. The connection state is shown at the top right.

## Appearance

Choose **Light**, **Dark** or **System**. The change takes effect immediately and is saved on this computer. **System** follows changes to the desktop appearance while GramVault is open. The default is **Dark**.

## List density

Choose **Compact** (28 px), **Standard** (32 px) or **Comfortable** (40 px) with the row height slider. Standard is the default. The choice applies to the file list and is saved on this computer.

## Downloads

Where downloaded and opened files are saved. Leave it empty to use the system Downloads folder, or type a full path or click **Browse…**, then **Save**. **Use the default** goes back to Downloads.

## Disk space

How much space GramVault's cache of downloaded files uses (up to 1 GB) and how much Telegram's temporary copies take. **Free up space** deletes Telegram's temporary copies: the files stay in the channel. See [Storage used](./storage).

## Archive space

With an archive open, this card shows what its files take, worked out from the catalog on your PC:

- **Files**: how many files are outside the trash and their total size. Two identical files count twice; files deleted from the trash do not count.
- **In the trash**: the files in the trash and the space that emptying it would free.

## Permanent deletion

**Permanent deletion from the trash**, off by default. When on, the trash can delete items for good, including their documents in the channel. See [Trash](./trash#deleting-for-good).

## Automatic checkpoints

A checkpoint is a full copy of the catalog saved in the channel. It makes rebuilding the archive on another PC fast, because GramVault reads the latest checkpoint and only the changes after it.

- **Automatic checkpoints**, on by default: GramVault saves one every 500 changes, while it is idle.
- The slider sets how often: every 100, 200, 500, 1,000 or 2,000 changes. More frequent checkpoints make recovery faster and use a little more space in the channel.
- The card shows when the latest checkpoint was made. **Create now** saves one immediately.

## Show in File Explorer

Windows only. Your archives as folders in File Explorer, with files that download when you open them; below it, **Show in the navigation pane** adds GramVault next to OneDrive. See [Archives in File Explorer](./file-explorer).

## Account

To open another archive or create a new one, use the menu at the top of the folder tree (see [Files and folders](./files)).

- **Sign out of Telegram** ends the session on this PC, after a confirmation. Your archive and files stay in the channel; you sign in again on the next launch.
- **Change API credentials** signs out and reopens the credentials page of the setup. The card also shows the `api_id` in use.

## Archive password

In an open encrypted archive, use **Change password** to set a new password. See [Encrypted archives](./encryption#change-the-password).

## Language

English or Italian. The change applies at once and is kept between launches. This guide and the website are in English.

## Maintenance

Tools you rarely need. Each one shows its result in its own row.

| Tool | What it does |
| --- | --- |
| **Archive status** | Files, verified copies and pending changes. Sends nothing. |
| **Complete uploads** | Sends pending changes now. It normally happens by itself. |
| **Check the restore** | Rebuilds the catalog from the channel as a test and compares it with the one on your PC. Sends nothing. |
| **Check the catalog** | Checks the catalog on your PC: folders, file contents and their copies, the history of changes and the cached copies. Problems that may lose data are shown in red. Sends nothing and works offline. |
| **Check the channel** | Looks for uncertain sends, missing copies and permission problems, and reports them in plain words. GramVault also runs it after every reconnection. |
