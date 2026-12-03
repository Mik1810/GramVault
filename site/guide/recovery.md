# New PC and recovery

GramVault records every change in the channel, so most problems are solved by reading the channel again. No procedure here deletes anything from Telegram.

## Moving to a new PC

1. On the old PC, open [Transfers](./transfers) and wait until everything is confirmed in the channel. Then close GramVault and do not use it there anymore.
2. On the new PC, [install GramVault](./getting-started#install) and go through the setup with the same Telegram account.
3. At the **Archive** step choose **Use a channel you already have** *(Usa un canale che hai già)* and pick the archive's channel.
4. GramVault asks **Rebuild the catalog?** *(Ricostruire il catalogo?)*. Click **Rebuild** *(Ricostruisci)*. It reads the latest checkpoint and the changes after it; it sends and deletes nothing.

Folders, names and states come back as they were. Files are downloaded only when you open or download them.

::: warning One PC at a time
An archive must be edited by one PC at a time: GramVault cannot stop two PCs from writing to it together. Rebuild on the new PC only once the old one is no longer used.
:::

To check that the channel can rebuild your archive without moving PC, use **Verify restore** *(Verifica il ripristino)* in [Settings](./settings#maintenance): it rebuilds the catalog as a test and compares it with yours.

## Common situations

### GramVault was closed during an upload

Nothing to do. On the next launch the queue resumes, and uploads that were half done continue.

### A send got no answer

If the connection drops right after a send, GramVault does not know whether Telegram received it. The change shows **Checking in the channel** *(Verifica sul canale)*: GramVault looks for it in the channel and never sends it a second time blindly. It checks again on every launch and reconnection. If it stays uncertain, you can **Cancel** *(Annulla)* it in Transfers; a document that did reach the channel stays there and is never deleted.

### The PC broke, or the data folder was deleted

Install GramVault on the PC you have and follow [Moving to a new PC](#moving-to-a-new-pc). Changes still waiting on the lost PC are lost; everything confirmed in the channel comes back.

### You were signed out of Telegram

After signing out, or if the session is ended from another device, GramVault stops and asks you to sign in again. Your queue and your catalog stay as they were; after signing in with the same account, pending changes resume.

### A file was deleted from a Telegram app

Its **Copy** shows **Missing** *(Mancante)*. The file stays in the catalog, but opening or downloading it reports the problem instead of giving damaged data. If you have an [export](./backup), take the file from there and upload it again.

### The archive became read-only

GramVault reads the changes in the channel in order. If one is missing, for example because a control document was deleted, it stops at the last complete change and opens the archive read-only, with an explanation. Do not delete GramVault's documents from the channel; if it happens, an [export](./backup) keeps your files safe while you investigate.
