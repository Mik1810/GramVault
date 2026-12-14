# Encrypted archives

When you create an encrypted archive, GramVault encrypts the files, file and folder names, change log and checkpoints on your PC before uploading them to Telegram. Telegram still sees the channel, message times, document sizes and short technical captions. Your local catalog, downloads and exports are readable on your PC.

## Create an encrypted archive

1. In setup, choose **Create a new archive**. If GramVault is already set up, open the archive menu and choose **New archive**.
2. Turn on **Encrypt this archive**. Enter and repeat a password with at least 12 characters.
3. Generate the recovery key, copy it somewhere safe outside the archive and check **I saved the recovery key**. Finish creating the archive.

<img class="shot" src="/images/encryption-create.png" alt="Creating an encrypted archive: password and recovery key">

::: warning Keep your recovery key
Either the password or the recovery key can open the archive. If you lose both and no PC still has the saved key, your files cannot be recovered. Store the recovery key separately from the password and the archive itself.
:::

To move an existing archive to encryption, [export it](./backup), create a new encrypted archive and upload the exported files there.

## Open it on another PC

Follow [New PC and recovery](./recovery). Choose the existing channel, close GramVault on the old PC and confirm that it is closed. Enter the archive password, or select **Use the recovery key**, then click **Unlock archive**. GramVault rebuilds the catalog from the channel and downloads individual files when you ask for them.

On Windows the key is protected for your Windows user. On Linux GramVault uses the system keyring. With a saved key, reopening GramVault on the same PC does not prompt again. Signing out of Telegram from GramVault removes the local key, so the next opening asks for the password or recovery key.

## Change the password

Open the encrypted archive and go to **Settings → Archive password → Change password**. Enter and repeat the new password. GramVault verifies the new password-protected key document in the channel before removing older ones. If the operation is interrupted, retry with the same new password. The recovery key and the existing files stay usable.

Someone who already saved a copy of an earlier key document and knows its password can still recover the archive key from that copy. If the archive key itself has been exposed, export your files and upload them to a new encrypted archive with a new recovery key.

## Decrypt a file without GramVault

If you have the recovery key and know which encrypted document to download, save the document from Telegram. Put the recovery key on a single line in a local file, such as `recovery-key.txt`, and use `rage` 0.13 or later:

```sh
rage --decrypt --identity recovery-key.txt --output note.txt note.age
```

In the channel, encrypted documents use opaque names such as `<id>.age`. Files in parts have names such as `<id>.001.age`, `<id>.002.age` and so on. Decrypt each part separately and give the outputs matching numeric suffixes, for example `film.mkv.001` and `film.mkv.002`. Join the pieces in numeric order using the commands in [New PC and recovery](./recovery#rebuilding-a-file-without-gramvault). Keep every part. The recovery key grants access to the whole archive, so keep its text file private.
