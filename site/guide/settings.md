# Settings

Open **Settings** at the bottom of the folder tree. The connection state is shown at the top right.

## Downloads

Where downloaded and opened files are saved. Leave it empty to use the system Downloads folder, or type a full path or click **Browse…**, then **Save**. **Use the default** goes back to Downloads.

## Disk space

How much space GramVault's cache of downloaded files uses (up to 1 GB) and how much Telegram's temporary copies take. **Free up space** deletes Telegram's temporary copies: the files stay in the channel. See [Storage used](./storage).

## Permanent deletion

**Permanent deletion from the trash**, off by default. When on, the trash can delete items for good, including their documents in the channel. See [Trash](./trash#deleting-for-good).

## Automatic checkpoints

A checkpoint is a full copy of the catalog saved in the channel. It makes rebuilding the archive on another PC fast, because GramVault reads the latest checkpoint and only the changes after it.

- **Automatic checkpoints**, on by default: GramVault saves one every 500 changes, while it is idle.
- The slider sets how often: every 100, 200, 500, 1,000 or 2,000 changes. More frequent checkpoints make recovery faster and use a little more space in the channel.
- The card shows when the latest checkpoint was made. **Create now** saves one immediately.

## Account

To open another archive or create a new one, use the menu at the top of the folder tree (see [Files and folders](./files)).

- **Sign out of Telegram** ends the session on this PC, after a confirmation. Your archive and files stay in the channel; you sign in again on the next launch.
- **Change API credentials** signs out and reopens the credentials page of the setup. The card also shows the `api_id` in use.

## Language

English or Italian. The change applies at once and is kept between launches. This guide and the website are in English.

## New versions

On by default. Once a day GramVault asks GitHub for the latest published version and, when there is a newer one, shows a notice in the file explorer with a button to the Releases page; closing the notice hides it until the next version. **Check now** asks at once. Nothing is downloaded or installed by itself: you download the new package and install it as the first time. Turn the switch off to stop the check; see [Privacy](../privacy#new-versions).

## Maintenance

Tools you rarely need. Each one shows its result in its own row.

| Tool | What it does |
| --- | --- |
| **Archive status** | Files, verified copies and pending changes. Sends nothing. |
| **Complete uploads** | Sends pending changes now. It normally happens by itself. |
| **Check the restore** | Rebuilds the catalog from the channel as a test and compares it with the one on your PC. Sends nothing. |
| **Check the channel** | Looks for uncertain sends, missing copies and permission problems, and reports them in plain words. GramVault also runs it after every reconnection. |
