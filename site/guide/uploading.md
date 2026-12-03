# Uploading

## How to upload

- **Drag** files or whole folders from File Explorer into the window. Drop them on a folder in the list or in the tree to upload them there; drop them on an empty area to upload into the folder you are in.
- **Upload file** *(Carica file)* opens the Windows file picker; you can pick several files.
- **Upload folder** *(Carica cartella)* uploads a folder with everything inside it, subfolders included.

GramVault adds the files to a queue and returns control right away: you can keep browsing while they upload. The progress bar shows the bytes sent, the speed and the estimated time.

## What happens to a file

1. **Preparing** *(Preparazione del file)*: GramVault makes a working copy of the file and computes its SHA-256 fingerprint. This way the bytes sent are exactly the ones you picked, even if the original changes meanwhile.
2. **Sending to Telegram** *(Invio a Telegram)*: the file is uploaded to the channel as a regular document.
3. **Confirming in the channel** *(Conferma sul canale)*: GramVault records the new file in the channel's change log. Only then is the file part of the archive. This step can take a minute or two after the bytes reach 100%.

The working copy is deleted as soon as Telegram confirms the upload.

## Limits and checks

- **Size:** up to 2,000 MiB per file. Larger files are refused, not split.
- **Same name:** if the folder already has an item with that name, the file is skipped and the reason is shown. Nothing is ever replaced.
- **Same content:** if the archive already holds the same bytes, the new file points to the copy already in the channel and nothing is uploaded again.
- **Files in use:** a file kept open with exclusive access by another program cannot be read. Close the program and upload it again.
- **Links and shortcuts** inside an uploaded folder are skipped.

## Interruptions

If you close GramVault or the PC restarts during an upload, the queue resumes on the next launch. A folder upload continues where it stopped, without duplicating the files already uploaded.

Uploading needs a connection. Without one, the commands that change the archive are disabled until it comes back.
