# Scripting GramVault from the command line

`gramvault-cli` has a small set of commands meant for scripts ([#128](https://github.com/Mik1810/GramVault/issues/128)). Their output and exit codes are a contract.

## Where it is

Since version 1.11.0 it comes with GramVault, always of the same version:

| Package | How to call it |
| --- | --- |
| Windows installer | `& "$env:ProgramFiles\GramVault\gramvault-cli.exe" archives` (PowerShell). The folder is not added to `PATH` |
| `.deb` | `gramvault-cli archives` |
| AppImage | `./gramvault-<version>-x86_64.AppImage cli archives` |
| Flatpak | `flatpak run --command=gramvault-cli io.github.Mik1810.GramVault archives` |

The examples below use `gramvault-cli` for all of them. The Microsoft Store version does not have it.

**The Flatpak is sandboxed.** The program sees only the Download folder there; for another one add `--filesystem=/path` after `flatpak run`, for that command alone. It has the data of the Flatpak, not of the other packages.

**From source**, `cargo build --release -p gramvault-cli` also brings in the developer tools (`auth`, the probes, `fsck` and others), which may change at any time and are in no package. `--no-default-features` leaves them out.

## Commands that read this PC

`archives`, `list` and `verify-export` read only what is on this PC. They do not contact Telegram, ask for no password and take no lock, so they work while GramVault is open. They change nothing.

- **Data folder:** the app's own, by default. `--data-dir <absolute path>`, before the command, picks another one.
- **Freshness:** they show the archive as this PC last saw it.
- **Encrypted archives:** they are listed too, with names in clear: the local catalog is readable on this PC, as it is by the app.

## Commands

### `archives`

```sh
gramvault-cli archives
```

```json
{
  "schema": 1,
  "ok": true,
  "archives": [
    {
      "id": "7c1d4e0a-2b9f-4a51-9c33-5f8e0d6a1b42",
      "name": "Documents",
      "encrypted": false,
      "read_only": false,
      "last_change": 310
    }
  ]
}
```

`last_change` is the number of the last confirmed change. An archive whose catalog cannot be read, for instance one written by a newer GramVault, is not in the list: its id is in an `unreadable` array, present only when there is one.

### `list`

```sh
gramvault-cli list --archive Documents --path /Photos --recursive
```

`--archive` takes an id or a name. `--path` starts from that folder, or names a single file; the default is the top of the archive. `--recursive` also lists what is below the subfolders. Names are matched ignoring case and printed as they are.

```json
{
  "schema": 1,
  "ok": true,
  "archive": "7c1d4e0a-2b9f-4a51-9c33-5f8e0d6a1b42",
  "path": "/Photos",
  "entries": [
    { "path": "/Photos/2026", "type": "folder" },
    {
      "path": "/Photos/2026/sea.jpg",
      "type": "file",
      "size": 2481337,
      "sha256": "9f2c...",
      "uploaded_at": "2026-12-20T18:04:11Z"
    }
  ]
}
```

Entries are sorted by path. The trash and earlier versions are left out. `size` is in bytes.

### `verify-export`

```sh
gramvault-cli verify-export /backup/Documents
```

Checks an exported folder against its `gramvault-export.json`, reading every file.

```json
{
  "schema": 1,
  "ok": false,
  "files": 120,
  "verified": 131,
  "mismatched": ["Photos/2026/sea.jpg"],
  "incomplete": []
}
```

`verified` counts the files and folders that match, `files` only the files. `mismatched` are written entries that are now missing or different; `incomplete` are entries the export never wrote. Files added to the folder afterwards are not looked at.

## Commands that use Telegram

`download` and `export` only read the channel: they send, change and delete nothing there. `upload` adds to it.

- **Close GramVault first** (`gramvault --quit`): one program at a time can use the Telegram session.
- **Sign-in and credentials are the app's.** No phone number, code or password is ever asked or passed. If the sign-in is over, open the app, sign in and close it.
- **Same version.** A catalog of another GramVault version is refused, so that the program never upgrades the data of an older installed app.
- **TDLib:** the packages have it where the program looks. Built from source it needs `tdjson.dll` (`libtdjson.so`) beside it, or `--tdjson <path>`: use the one of the same version as the app.
- The archive the app opens next does not change.
- **Progress** goes to standard error, such as `Downloading 12.3 / 20.0 MB`: one line written over in a terminal, a line every few seconds elsewhere. It counts the files moving now, not the whole command. `Checking` is an upload being read back. Its text is for people and may change.
- An interrupted `download` or `export` is not resumed by running it again: `export` writes a new folder each time.

### `download`

```sh
gramvault-cli download --archive Documents --path /Photos/sea.jpg --to /backup
```

```json
{ "schema": 1, "ok": true, "file": "/backup/sea.jpg", "size": 2481337 }
```

`--to` must exist. A file already there is never overwritten: the new one takes a numbered name, such as `sea (1).jpg`, even with the same content. `file` says which was written.

### `export`

```sh
gramvault-cli export --archive Documents --path /Photos --to /backup
```

```json
{
  "schema": 1,
  "ok": true,
  "folder": "/backup/Photos",
  "files": 120,
  "verified": 131,
  "mismatched": [],
  "incomplete": []
}
```

Without `--path` the whole archive is exported. The folder is a new one, with the manifest that `verify-export` reads. When a file could not be written, `ok` is false, the exit code is 1 and `incomplete` names it.

### `upload`

```sh
gramvault-cli upload --archive Documents --to /Photos sea.jpg /home/me/Summer
```

```json
{
  "schema": 1,
  "ok": false,
  "files": 12,
  "folders": 2,
  "skipped": [{ "name": "sea.jpg", "reason": "name_taken" }],
  "failed": [],
  "also_sent": 1,
  "still_queued": 0
}
```

Files and folders go into `--to`, a folder the archive already has (its top by default), at most 1,000 at once. The command returns when they are confirmed on the channel.

- `files` and `folders` were confirmed, those inside the folders included.
- `skipped` were never queued. A taken name is `name_taken`: nothing is replaced, no new version is made and folders are not merged. Others are `link`, `in_use`, `unreadable`, `denied`, `vanished`, `changed`, `too_large`, `no_space`, `invalid_name`, `not_regular` and `away`; anything else is a description. Inside a folder, `name` is the path from there.
- `failed` were queued and did not succeed.
- **One queue:** changes the app had left waiting go too. `also_sent` counts them, `still_queued` what is left for the app or the next `upload`.
- **Left to the app:** the import of the Saved Messages, which may be paused or turned off there, and deleting from the channel the content of files deleted for good.
- **Interrupted, or without a connection:** what was queued stays so and is sent later. `stopped` then says why, if the command could still answer.
- Files uploaded this way have no preview picture.

`ok` is false, and the exit code 1, when anything was skipped, failed or stopped.

## Errors and exit codes

Standard output always holds exactly one JSON object, also for errors (except `--help`):

```json
{ "schema": 1, "ok": false, "error": { "code": "archive_not_found", "message": "No archive named Documents on this PC." } }
```

| Exit code | Meaning | `error.code` |
| --- | --- | --- |
| 0 | Done | |
| 1 | `verify-export` or `export` found differences, or `upload` left something out (no `error` object); or the transfer failed | `download_failed`, `export_failed`, `upload_failed` |
| 2 | Wrong command line or configuration | `usage` |
| 3 | Not found, or two archives with that name | `archive_not_found`, `archive_ambiguous`, `path_not_found`, `not_a_file`, `not_a_folder` |
| 4 | Data that cannot be read or used | `data_unreadable`, `catalog_newer`, `catalog_version`, `manifest_unreadable`, `credentials_unreadable`, `session_unavailable`, `session_ambiguous`, `proxy_unreadable`, `other_account`, `archive_unavailable`, `archive_read_only` |
| 5 | Sign-in needed | `sign_in_needed` |
| 6 | GramVault is open | `app_open` |
| 7 | Telegram cannot be reached | `offline` |

Scripts should look at the exit code and at `error.code`; `message` is for people. Fields may be added without changing `schema`; removing or changing one changes it.
