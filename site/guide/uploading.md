# Uploading

## How to upload

<GuideVideo src="/media/upload.mp4" poster="/images/upload-poster.png" label="Dragging a file into the window uploads it" />

- **Drag** files or whole folders from File Explorer, or the file manager of your Linux desktop, into the window. Drop them on a folder in the list or in the tree to upload them there; drop them on an empty area to upload into the folder you are in.
- **Upload files** opens the system file picker; you can pick several files.
- **Upload folder** uploads a folder with everything inside it, subfolders included.

GramVault adds the files to a queue and returns control right away: you can keep browsing while they upload. The progress bar shows the bytes sent, the speed and the estimated time.

## What happens to a file

1. **Preparing the file**: GramVault makes a working copy of the file and computes its SHA-256 fingerprint. This way the bytes sent are exactly the ones you picked, even if the original changes meanwhile.
2. **Sending to Telegram**: the file is uploaded to the channel as a regular document.
3. **Confirming on the channel**: GramVault records the new file in the channel's change log. Only then is the file part of the archive. This step can take a minute or two after the bytes reach 100%.

The working copy is deleted as soon as Telegram confirms the upload.

### Files over 2,000 MiB

A larger file is uploaded in parts of 1,900 MiB, which appear in the channel as `name.001`, `name.002` and so on (see [Storage used](./storage#on-telegram)). GramVault reads the file once to compute the fingerprints of the file and of each part, without copying it. Then each part in turn is copied, checked, sent and deleted once Telegram confirms it, so the working copy is never larger than one part. In the archive it stays a single file.

Because the parts are read from the original, **leave the file unchanged until the upload is done**: if it changes meanwhile, the upload stops before sending the changed part, with the reason "the file changed while it was being prepared or uploaded". Upload it again once it is ready.

## Limits and checks

- **Size:** a file up to 2,000 MiB becomes one document; a larger one goes in parts, up to 999 of them (about 1.85 TB). A file that would need more is refused with the reason.
- **Same name:** if the folder already has an item with that name, the file is skipped and the reason is shown. Nothing is ever replaced.
- **Same content:** if the archive already holds the same bytes, the new file points to the copy already in the channel and nothing is uploaded again.
- **Files in use:** a file kept open with exclusive access by another program cannot be read. Close the program and upload it again.
- **Links and shortcuts** inside an uploaded folder are skipped.

## Interruptions

If you close GramVault or the PC restarts during an upload, the queue resumes on the next launch. A folder upload continues where it stopped, without duplicating the files already uploaded. A file in parts continues from the first part not yet confirmed: the parts already in the channel are not sent again.

Uploading needs a connection. Without one, the commands that change the archive are disabled until it comes back.
