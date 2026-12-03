# Settings

Open **Settings** *(Impostazioni)* at the bottom of the folder tree. The connection state is shown at the top right.

## Downloads

Where downloaded and opened files are saved. Leave it empty to use the Windows Downloads folder, or type a full path or click **Browse…** *(Sfoglia…)*, then **Save** *(Salva)*. **Use the default** *(Usa la predefinita)* goes back to Downloads.

## Disk space

How much space GramVault's cache of downloaded files uses (up to 1 GB) and how much Telegram's temporary copies take. **Free up space** *(Libera spazio)* deletes Telegram's temporary copies: the files stay in the channel. See [Storage used](./storage).

## Permanent deletion

**Permanent deletion from the trash** *(Eliminazione definitiva dal cestino)*, off by default. When on, the trash can delete items for good, including their documents in the channel. See [Trash](./trash#deleting-for-good).

## Automatic checkpoints

A checkpoint is a full copy of the catalog saved in the channel. It makes rebuilding the archive on another PC fast, because GramVault reads the latest checkpoint and only the changes after it.

- **Automatic checkpoints** *(Checkpoint automatici)*, on by default: GramVault saves one every 500 changes, while it is idle.
- The slider sets how often: every 100, 200, 500, 1,000 or 2,000 changes. More frequent checkpoints make recovery faster and use a little more space in the channel.
- The card shows when the latest checkpoint was made. **Create now** *(Crea ora)* saves one immediately.

## Account and channel

- **Change channel** *(Cambia canale)* opens another archive, or creates a new one. The menu at the top of the folder tree does the same and lists the archives you have opened before.
- **Sign out of Telegram** *(Esci da Telegram)* ends the session on this PC, after a confirmation. Your archive and files stay in the channel; you sign in again on the next launch.
- **Change API credentials** *(Cambia credenziali API)* signs out and reopens the credentials page of the setup. The card also shows the `api_id` in use.

## Maintenance

Tools you rarely need. Each one shows its result in its own row.

| Tool | What it does |
| --- | --- |
| **Archive status** *(Stato dell’archivio)* | Files, verified copies and pending changes. Sends nothing. |
| **Finish uploads** *(Completa gli invii)* | Sends pending changes now. It normally happens by itself. |
| **Verify restore** *(Verifica il ripristino)* | Rebuilds the catalog from the channel as a test and compares it with the one on your PC. Sends nothing. |
| **Check the channel** *(Controlla il canale)* | Looks for uncertain sends, missing copies and permission problems, and reports them in plain words. GramVault also runs it after every reconnection. |
