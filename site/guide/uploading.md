# Uploading

## How to upload

<GuideVideo src="/media/upload.mp4" poster="/images/upload-poster.png" label="Dragging a file into the window uploads it" />

- **Drag** files or whole folders from File Explorer, or the file manager of your Linux desktop, into the window. Drop them on a folder in the list or in the tree to upload them there; drop them on an empty area to upload into the folder you are in.
- **Upload** in the toolbar opens a menu. **Files** opens the system file picker; you can pick several files.
- **Folder**, in the same menu, uploads a folder with everything inside it, subfolders included.
- **Saved Messages** brings in files you sent to yourself on Telegram. It is there only after you turn it on: see [below](#saved-messages).

GramVault adds the files to a queue and returns control right away: you can keep browsing while they upload. The progress bar shows the bytes sent, the speed and the estimated time.

## What happens to a file

1. **Preparing the file**: GramVault makes a working copy of the file and computes its SHA-256 fingerprint. This way the bytes sent are exactly the ones you picked, even if the original changes meanwhile.
2. **Sending to Telegram**: the file is uploaded to the channel as a regular document.
3. **Confirming on the channel**: GramVault records the new file in the channel's change log. Only then is the file part of the archive. This step can take a minute or two after the bytes reach 100%.

The working copy is deleted as soon as Telegram confirms the upload.

### Files over 2,000 MiB

A larger file is uploaded in parts of 1,900 MiB, which appear in the channel as `name.001`, `name.002` and so on (see [Storage used](./storage#on-telegram)). GramVault reads the file once to compute the fingerprints of the file and of each part, without copying it. Then each part in turn is copied, checked, sent and deleted once Telegram confirms it, so the working copy is never larger than one part. In the archive it stays a single file.

Because the parts are read from the original, **leave the file unchanged until the upload is done**: if it changes meanwhile, the upload stops before sending the changed part, with the reason "the file changed while it was being prepared or uploaded". Upload it again once it is ready.

## Import from your Saved Messages <Badge type="tip" text="1.10+" /> {#saved-messages}

Brings files from your **Saved Messages**, the chat with yourself on Telegram, into the archive. The originals stay on Telegram.

### Turn it on

It is off at first, and until you turn it on GramVault does not read that chat. Open **Settings**, **Account** and turn on **Saved Messages**. From then on **Upload** has a third item, **Saved Messages**; it is also in the menu you get by right-clicking an empty area of the list.

<img class="shot" src="/images/settings-account.png" alt="Settings, Account: the two switches of the Saved Messages">

### Choose the files

**Upload**, then **Saved Messages**, lists the files in your Saved Messages, from the newest; **Show older files** goes further back. Tick the ones you want, a whole month or everything with **Select all**, and click **Import**: they go into **Saved Messages**, a blue folder at the top of the archive that the first import makes. **Change**, at the top of the window, chooses another folder or makes a new one. **Select all** first reads all your Saved Messages, which takes a while if there are many.

<img class="shot" src="/images/import-saved.png" alt="Choosing files from the Saved Messages">

The buttons at the top right switch between a list and a grid. Photos and videos show a small picture when Telegram has one; the others, such as many photos sent as files, show the icon of their type. Names can be changed in the list.

- **Names:** a file keeps the name it was sent with. Photos, voice messages and other files without one get their kind and the date and time they were sent, such as `Photo 2026-12-29 10.30.15.jpg`; a song gets its artist and title. You can type another name before importing, or take it from the caption with **Use as name**. If the folder already has that name, a number is added.
- **Already imported** files are marked in the list, as long as they are in the archive and not in the trash.

Telegram compresses photos when they are sent as photos: GramVault imports the largest version Telegram has, not the original. Messages that delete themselves are not listed.

### While it runs

The window closes when the import starts and you can keep working. Files come in one after the other, the newest first. [Transfers](./transfers#import) shows the whole import as one row, with how much is done and the time left.

<img class="shot" src="/images/transfers-import.png" alt="Transfers: an import from the Saved Messages in one row, with Pause and Cancel">

- **Pause** stops the file on its way, whether it is being downloaded or uploaded. **Resume** goes on from where it was. The pause stays after closing GramVault; an import that is not paused goes on by itself at the next launch.
- **Cancel** stops what is left, the file on its way included. Files already imported stay in the archive.
- **Turning the switch off** in Settings does the same as **Cancel**, and removes **Saved Messages** from **Upload**.

### New files by themselves <Badge type="tip" text="1.11+" /> {#new-files}

In **Settings**, **Account**, below **Saved Messages**, turn on **Import new files by itself**. From then on the files you send to your Saved Messages go into **Saved Messages** in the archive that is open at that moment, without you choosing them. It is off at first.

- **One archive:** the new files go into the one you turned it on for, while GramVault is open with that archive. What arrives in the meantime comes in the next time you open it. To use another archive, open it, then turn the switch off and on again.
- **Only new files:** those already in the chat, or sent while the switch is off, can be imported by hand. A file you delete from the archive does not come back, and one you delete from Telegram stays in the archive.
- **One PC:** turn it on on one PC only. On two, each file comes in twice.
- **Notices:** only when a file could not be imported. You can then import it by hand.

GramVault never writes in that chat.

### What it uses of your connection

| File | What happens |
| --- | --- |
| Sent as a file, in an archive without encryption | Downloaded once, to record its fingerprint; then Telegram copies it into the channel by itself. Nothing is uploaded. |
| Photos, videos, music and voice messages | Downloaded, then uploaded. |
| Any file, in an [encrypted archive](./encryption) | Downloaded, encrypted on your PC, then uploaded. |

If Telegram does not allow the copy, GramVault uploads the file as usual.

## Limits and checks

- **Size:** a file up to 2,000 MiB becomes one document; a larger one goes in parts, up to 999 of them (about 1.85 TB). A file that would need more is refused with the reason.
- **Same name:** if the folder already has an item with that name, the file is skipped and the reason is shown. Nothing is ever replaced.
- **Same content:** if the archive already holds the same bytes, the new file points to the copy already in the channel and nothing is uploaded again.
- **Files in use:** a file kept open with exclusive access by another program cannot be read. Close the program and upload it again.
- **Links and shortcuts** inside an uploaded folder are skipped.

## Interruptions

If you close GramVault or the PC restarts during an upload, the queue resumes on the next launch. A folder upload continues where it stopped, without duplicating the files already uploaded. A file in parts continues from the first part not yet confirmed: the parts already in the channel are not sent again.

Uploading needs a connection. Without one, the commands that change the archive are disabled until it comes back.
