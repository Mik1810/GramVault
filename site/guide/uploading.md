# Uploading

## How to upload

<GuideVideo src="/media/upload.mp4" poster="/images/upload-poster.png" label="Dragging a file into the window uploads it" />

- **Drag** files or whole folders from File Explorer, or the file manager of your Linux desktop, into the window. Drop them on a folder in the list or in the tree to upload them there; drop them on an empty area to upload into the folder you are in.
- **Upload** in the toolbar opens a menu. **Files** opens the system file picker; you can pick several files.
- **Folder**, in the same menu, uploads a folder with everything inside it, subfolders included.
- **Saved Messages** brings in files you sent to yourself on Telegram: see [below](#saved-messages).

GramVault adds the files to a queue and returns control right away: you can keep browsing while they upload. The progress bar shows the bytes sent, the speed and the estimated time.

## What happens to a file

1. **Preparing the file**: GramVault makes a working copy of the file and computes its SHA-256 fingerprint. This way the bytes sent are exactly the ones you picked, even if the original changes meanwhile.
2. **Sending to Telegram**: the file is uploaded to the channel as a regular document.
3. **Confirming on the channel**: GramVault records the new file in the channel's change log. Only then is the file part of the archive. This step can take a minute or two after the bytes reach 100%.

The working copy is deleted as soon as Telegram confirms the upload.

### Files over 2,000 MiB

A larger file is uploaded in parts of 1,900 MiB, which appear in the channel as `name.001`, `name.002` and so on (see [Storage used](./storage#on-telegram)). GramVault reads the file once to compute the fingerprints of the file and of each part, without copying it. Then each part in turn is copied, checked, sent and deleted once Telegram confirms it, so the working copy is never larger than one part. In the archive it stays a single file.

Because the parts are read from the original, **leave the file unchanged until the upload is done**: if it changes meanwhile, the upload stops before sending the changed part, with the reason "the file changed while it was being prepared or uploaded". Upload it again once it is ready.

## Import from your Saved Messages {#saved-messages}

**Upload**, then **Saved Messages**, lists the files in your Saved Messages, from the newest; **Show older files** goes further back. Tick the ones you want, a whole month or everything with **Select all**, and click **Import**: they go into the folder that is open. The originals stay on Telegram. **Select all** first reads all your Saved Messages, which takes a while if there are many.

The buttons at the top right switch between a list and a grid. Photos and videos show a small picture when Telegram has one; the others, such as many photos sent as files, show the icon of their type. Names can be changed in the list.

- **Names:** a file keeps the name it was sent with. Photos, voice messages and other files without one get their kind and the date and time they were sent, such as `Photo 2026-12-29 10.30.15.jpg`; a song gets its artist and title. You can type another name before importing, or take it from the caption with **Use as name**. If the folder already has that name, a number is added.
- **In the background:** files are downloaded and uploaded one after the other, the newest first. The window closes when the import starts and you can keep working; Transfers shows how far it is, with **Pause** and **Cancel**.
- **Pause** stops the download, which later goes on from where it was; a file already being uploaded is finished. The pause stays after closing GramVault. An import that is not paused goes on by itself at the next launch.
- **Cancel** stops what is left. Files already imported stay in the archive.
- **Already imported** files are marked in the list, as long as they are in the archive and not in the trash.

Telegram compresses photos when they are sent as photos: GramVault imports the largest version Telegram has, not the original. Messages that delete themselves are not listed. Each file is downloaded and then uploaded again, so it uses your connection twice.

## Limits and checks

- **Size:** a file up to 2,000 MiB becomes one document; a larger one goes in parts, up to 999 of them (about 1.85 TB). A file that would need more is refused with the reason.
- **Same name:** if the folder already has an item with that name, the file is skipped and the reason is shown. Nothing is ever replaced.
- **Same content:** if the archive already holds the same bytes, the new file points to the copy already in the channel and nothing is uploaded again.
- **Files in use:** a file kept open with exclusive access by another program cannot be read. Close the program and upload it again.
- **Links and shortcuts** inside an uploaded folder are skipped.

## Interruptions

If you close GramVault or the PC restarts during an upload, the queue resumes on the next launch. A folder upload continues where it stopped, without duplicating the files already uploaded. A file in parts continues from the first part not yet confirmed: the parts already in the channel are not sent again.

Uploading needs a connection. Without one, the commands that change the archive are disabled until it comes back.
