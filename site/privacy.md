# Privacy

GramVault has no servers of its own. It collects no statistics, sends no telemetry and receives no data: it talks to Telegram, from your PC, and asks GitHub for new versions (see below). There is no GramVault account.

## What goes to Telegram

Into the private channel you chose, in your own account:

- **your files**, as they are, as regular Telegram documents;
- **control documents** with the structure of the archive: file and folder names, sizes, dates and SHA-256 fingerprints;
- **checkpoints**, full copies of that catalog.

To sign in, GramVault sends Telegram your phone number, the code and, if you use it, your two-step verification password, exactly as any Telegram app does. They go only to Telegram.

## New versions

Once a day GramVault asks GitHub's public API for the list of published releases, to tell you when a newer version is out. The request carries nothing about you or your archive; GitHub sees it like any visit to its website, with your IP address. Nothing is downloaded or installed by itself: the notice only opens the Releases page. You can turn the check off in Settings, under New versions.

## What stays on your PC

In `%LOCALAPPDATA%\GramVault` on Windows and `~/.local/share/gramvault` on Linux (with the Flatpak, `~/.var/app/io.github.Mik1810.GramVault/data/gramvault`), readable only by your user account:

| Data | Protection |
| --- | --- |
| Telegram session | The session database is encrypted with a key protected for your user account, by Windows or on Linux by the system keyring |
| Your API credentials (`api_id`, `api_hash`) | Encrypted for your user account, by Windows or on Linux with a key in the system keyring; the `api_hash` is never shown again |
| Catalog of the archive | Stored in a local database |
| Downloaded and verified files | Kept in the cache, up to 1 GB |
| Technical log | Steps of the archive (counts, timings, states), without file names or contents |

Another user, or the same files copied to another PC, cannot decrypt the session or the credentials. On Linux, without a system keyring GramVault saves nothing rather than saving it unprotected.

## End-to-end encryption

GramVault does not encrypt your files. A private channel is not a secret chat: files sit on Telegram's servers like any other cloud content, and Telegram can technically read them. Do not use GramVault for sensitive data.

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
