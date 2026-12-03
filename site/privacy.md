# Privacy

GramVault has no servers of its own. It collects no statistics, sends no telemetry and receives no data: it only talks to Telegram, from your PC. There is no GramVault account.

## What goes to Telegram

Into the private channel you chose, in your own account:

- **your files**, as they are, as regular Telegram documents;
- **control documents** with the structure of the archive: file and folder names, sizes, dates and SHA-256 fingerprints;
- **checkpoints**, full copies of that catalog.

To sign in, GramVault sends Telegram your phone number, the code and, if you use it, your two-step verification password, exactly as any Telegram app does. They go only to Telegram.

## What stays on your PC

In `%LOCALAPPDATA%\GramVault`, readable only by your Windows user:

| Data | Protection |
| --- | --- |
| Telegram session | The session database is encrypted with a key protected by Windows for your user account |
| Your API credentials (`api_id`, `api_hash`) | Encrypted by Windows for your user account; the `api_hash` is never shown again |
| Catalog of the archive | Stored in a local database |
| Downloaded and verified files | Kept in the cache, up to 1 GB |
| Technical log | Steps of the archive (counts, timings, states), without file names or contents |

Another Windows user, or the same files copied to another PC, cannot decrypt the session or the credentials.

## End-to-end encryption

GramVault does not encrypt your files. A private channel is not a secret chat: files sit on Telegram's servers like any other cloud content, and Telegram can technically read them. Do not use GramVault for sensitive data.

## Inactive accounts

Telegram deletes accounts that stay inactive, with all their data and therefore the channel too: after 18 months by default. You can change the period in Telegram under Settings, Privacy and Security. This is Telegram's rule, not GramVault's.

## Reports

GramVault never sends logs anywhere. If you open an issue on GitHub, attaching the technical log is your choice; it holds no file names or contents. GitHub issues are public, so do not paste phone numbers, codes or API credentials into them.

## Removing everything

- **Sign out of Telegram** *(Esci da Telegram)* in Settings ends the session on this PC.
- Uninstalling GramVault removes the app but keeps `%LOCALAPPDATA%\GramVault` and the files in the channel, so a reinstall picks up where you left off.
- To remove everything from the PC, uninstall GramVault and delete `%LOCALAPPDATA%\GramVault`.
- The files and control documents in the channel stay in your Telegram account until you delete the channel in Telegram.

## Telegram

GramVault uses the Telegram API and is an independent project: it is not affiliated with, endorsed or sponsored by Telegram. Using it means accepting the [Telegram API Terms of Service](https://core.telegram.org/api/terms) and the [Telegram Terms of Service](https://telegram.org/tos), and Telegram's own [privacy policy](https://telegram.org/privacy) applies to everything stored in your account.
