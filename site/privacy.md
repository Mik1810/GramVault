# Privacy

GramVault has no servers of its own. It collects no statistics, sends no telemetry and receives no data: it talks to Telegram, from your PC, and to GitHub only if you turn on the [check for new versions](#new-versions). There is no GramVault account.

## What goes to Telegram

Into the private channel you chose, in your own account:

- **Your files** as Telegram documents.
- **Control documents** with the archive structure and **checkpoints** with full copies of the catalog.

In an [encrypted archive](./guide/encryption), GramVault encrypts these documents on your PC. The channel also holds a small bootstrap with the archive ID and key fingerprint, and an archive key document encrypted with your password.

To sign in with your number, GramVault sends Telegram the number and the code. With the QR code, it asks Telegram for a sign-in link and draws it on your PC: the link goes to no other service and is not written in the logs. Either way, if you use two-step verification, it sends your password too, exactly as any Telegram app does. All of this goes only to Telegram.

## What it reads on Telegram

GramVault reads the channel of your archive. To let you choose one, it lists the channels you created, with their name, their photo and the date of the last message; the photos are not kept on your PC. It does not read your **Saved Messages** unless you turn that on in Settings, Account: it is off at first. Once it is on, GramVault reads them only when you open **Upload**, **Saved Messages** to import files, and while it brings in the ones you chose. If you also turn on **Import new files by itself**, off at first too, it reads the messages that come from then on while the archive you turned it on for is open, looks for files in them and imports those. It shows their names, dates, sizes, captions and the small pictures Telegram has of them, which are not kept on your PC, and never changes or deletes a message.

## What stays on your PC

In `%LOCALAPPDATA%\GramVault` on Windows and `~/.local/share/gramvault` on Linux (with the Flatpak, `~/.var/app/io.github.Mik1810.GramVault/data/gramvault`), readable only by your user account:

| Data | Protection |
| --- | --- |
| Telegram session | The session database is encrypted with a key protected for your user account, by Windows or on Linux by the system keyring |
| Your API credentials (`api_id`, `api_hash`) | Encrypted for your user account, by Windows or on Linux with a key in the system keyring; the `api_hash` is never shown again |
| The proxy for Telegram, if you add one | Encrypted for your user account, like the API credentials. While it is on, whoever runs the proxy sees your IP address, as with any proxy |
| Archive key (encrypted archives) | Protected for your user by Windows or the Linux system keyring. Signing out from GramVault removes the local key. |
| Catalog of the archive | Stored in a local database |
| Downloaded files | Not kept here: they go straight to the folder you choose, and are yours |
| Files being imported from your Saved Messages | A copy of each, not encrypted, until it is uploaded or the import is cancelled; the list of what you imported (message numbers and names, without captions) stays. With **Import new files by itself**, also the number of the last message looked at, until you turn it off |
| Technical log | Steps of the archive (counts, timings, states), without file names or contents |

Another user, or the same files copied to another PC, cannot decrypt the session or the credentials. On Linux, without a system keyring GramVault saves nothing rather than saving it unprotected.

## New versions

The first time it opens, GramVault asks whether to check for updates. The check stays off until you choose **Turn on**, and you can change it at any time in Settings, under About.

When it is on, at each launch GramVault reads the public list of releases from GitHub (`api.github.com`). The request carries nothing about you or your archive; GitHub sees it like any visit to its website, with your IP address. If a newer version is out, a notice says so. With the Windows installer and the AppImage, **Download and install** downloads the new package from the release on GitHub, checks its two signatures and installs it only when you choose **Restart and update**. With the .deb and the Flatpak, the notice opens the [Download](./download) page of this site. Nothing is downloaded or installed without your click.

## Archive encryption

For unencrypted archives, Telegram can read the files and the catalog documents in the private channel. For encrypted archives, Telegram sees the channel, posting times, document sizes and technical captions. On your PC, the local catalog and any downloaded or exported files are readable by your user account.

## Inactive accounts

Telegram deletes accounts that stay inactive, with all their data and therefore the channel too: after 18 months by default. You can change the period in Telegram under Settings, Privacy and Security. This is Telegram's rule, not GramVault's.

## Reports

GramVault never sends logs anywhere. If you open an issue on GitHub, attaching the technical log is your choice; it holds no file names or contents. GitHub issues are public, so do not paste phone numbers, codes or API credentials into them.

## Removing everything

- **Sign out of Telegram** in Settings ends the session on this PC.
- Uninstalling GramVault removes the app but keeps the data folder and the files in the channel, so a reinstall picks up where you left off.
- To remove everything from the PC, uninstall GramVault and delete `%LOCALAPPDATA%\GramVault` (on Linux `~/.local/share/gramvault`; with the Flatpak, `flatpak uninstall --delete-data io.github.Mik1810.GramVault` removes the app and its folder together).
- The files and control documents in the channel stay in your Telegram account until you delete the channel in Telegram.

## Telegram

GramVault uses the Telegram API and is an independent project: it is not affiliated with, endorsed or sponsored by Telegram. Using it means accepting the [Telegram API Terms of Service](https://core.telegram.org/api/terms) and the [Telegram Terms of Service](https://telegram.org/tos), and Telegram's own [privacy policy](https://telegram.org/privacy) applies to everything stored in your account.
