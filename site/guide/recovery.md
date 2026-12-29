# New PC and recovery

GramVault records every change in the channel, so most problems are solved by reading the channel again. No procedure here deletes anything from Telegram.

## Moving to a new PC

1. On the old PC, open [Transfers](./transfers) and wait until everything is confirmed in the channel. Then close GramVault and do not use it there anymore.
2. On the new PC, [install GramVault](./getting-started#install) and go through the setup with the same Telegram account.
3. At the **Archive** step choose **Use a channel you already have** and pick the archive's channel.
4. For an encrypted archive, confirm the old PC is closed and [unlock it with the password or recovery key](./encryption#open-it-on-another-pc). For an unencrypted archive, click **Rebuild**. GramVault reads the latest usable checkpoint and the remaining changes.

Folders, names and states come back as they were. Files are downloaded only when you open or download them.

::: tip Close the old PC
Rebuild on the new PC once the old one is no longer used: changes still waiting there would otherwise reach the archive later. If it happens anyway, see [Two PCs at the same time](#two-pcs-at-the-same-time).
:::

To check that the channel can rebuild your archive without moving PC, use **Try a restore** in [Settings](./settings#maintenance): it rebuilds the archive in a test copy and compares it with yours.

## Two PCs at the same time <Badge type="tip" text="1.4+" /> {#two-pcs-at-the-same-time}

While an archive is open, GramVault notices within a few seconds when another PC changes it: the changes show up by themselves.

If two PCs change the archive at the same moment, the change that reached Telegram first wins. Nothing already confirmed is lost:

1. The PC whose change came second shows **This copy is out of date** above the file list, and the archive is read-only there.

   <img class="shot" src="/images/realign-notice.png" alt="This copy is out of date, with the Realign button">

2. Click **Realign**. If some of this PC's operations are still in progress, the button says how many it cancels, for example **Cancel 2 operations and realign**. GramVault rebuilds the catalog from the channel, with a progress bar.
3. If changes made on this PC did not make it into the archive, **Two PCs wrote at the same time** lists them. Tick the ones to put back and click **Recover**; a name already taken gets a number. Those that cannot be put back are at the end, with the reason. The list can also be a grid with thumbnails.

   <img class="shot" src="/images/left-out.png" alt="Two PCs wrote at the same time: the changes left out">

If you close the list, it stays in [Transfers](./transfers#left-out) for a week.

GramVault 1.3.0 and earlier do not know this rule: they open an archive that two PCs changed together as read-only. Update GramVault on every PC that uses the archive.

## Common situations

### GramVault was closed during an upload

Nothing to do. On the next launch the queue resumes, and uploads that were half done continue.

### A send got no answer

If the connection drops right after a send, GramVault does not know whether Telegram received it. The change shows **Checking on the channel**: GramVault looks for it in the channel and never sends it a second time blindly. It checks again on every launch and reconnection. If it stays uncertain, you can **Cancel** it in Transfers; a document that did reach the channel stays there and is never deleted.

### The PC broke, or the data folder was deleted

Install GramVault on the PC you have and follow [Moving to a new PC](#moving-to-a-new-pc). Changes still waiting on the lost PC are lost; everything confirmed in the channel comes back.

### You were signed out of Telegram

After signing out, GramVault asks you to sign in again. Your queue and catalog stay on the PC. Signing out from GramVault also removes the local keys for encrypted archives. Open an encrypted archive again with its password or recovery key.

### A file was deleted from a Telegram app

Its **Copy** shows **Missing**. The file stays in the catalog, but opening or downloading it reports the problem instead of giving damaged data. If you have an [export](./backup), take the file from there and upload it again.

A file over 2,000 MiB is stored in parts and needs every one of them: if a single part is deleted, the file shows **Missing** and a download stops at once with the reason, without fetching the other parts.

### The archive became read-only

GramVault reads the changes in the channel in order. If one is missing, for example because a control document was deleted, it stops at the last complete change and opens the archive read-only, with an explanation. Do not delete GramVault's documents from the channel; if it happens, an [export](./backup) keeps your files safe while you investigate.

The same happens in GramVault 1.1.0 and earlier when the channel holds a file over 2,000 MiB: they do not know files in parts, and show the archive read-only as changes from a newer version. Update GramVault on that PC.

## Rebuilding a file without GramVault

Start by saving the documents from a Telegram app. For an [encrypted archive](./encryption#decrypt-a-file-without-gramvault), decrypt each document first. In an unencrypted archive, a file up to 2,000 MiB is a single document with its own name.

A larger file is in parts named `film.mkv.001`, `film.mkv.002` and so on. Save all of them into one folder, then join them in order:

- **Windows, Command Prompt:** `copy /b film.mkv.001 + film.mkv.002 + film.mkv.003 film.mkv`, listing every part with `+`.
- **Windows, PowerShell**, for any number of parts:

  ```powershell
  $out = [IO.File]::Create("$PWD\film.mkv")
  Get-ChildItem film.mkv.??? | Sort-Object Name | ForEach-Object {
      $in = [IO.File]::OpenRead($_.FullName); $in.CopyTo($out); $in.Dispose()
  }
  $out.Dispose()
  ```

- **Linux and macOS:** `cat film.mkv.[0-9][0-9][0-9] > film.mkv`

The three-digit numbers keep the parts in the right order in any sorted list. Every part is needed: with one missing, the joined file is incomplete.
