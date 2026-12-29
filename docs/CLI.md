# Scripting GramVault from the command line

`gramvault-cli` has a small set of commands meant for scripts ([#128](https://github.com/Mik1810/GramVault/issues/128)). Their output and exit codes are a contract. **Every other command of the CLI is a developer tool** and may change at any time.

The CLI is not part of the installers yet: build it from source with `cargo build --release -p gramvault-cli`.

## What these commands need

They read only what is on this PC. They do not contact Telegram, ask for no password and take no lock, so they work while GramVault is open. They change nothing.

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

## Errors and exit codes

Standard output always holds exactly one JSON object, also for errors (except `--help`):

```json
{ "schema": 1, "ok": false, "error": { "code": "archive_not_found", "message": "No archive named Documents on this PC." } }
```

| Exit code | Meaning | `error.code` |
| --- | --- | --- |
| 0 | Done | |
| 1 | `verify-export` found differences (no `error` object) | |
| 2 | Wrong command line or configuration | `usage` |
| 3 | Not found, or two archives with that name | `archive_not_found`, `archive_ambiguous`, `path_not_found` |
| 4 | Data that cannot be read | `data_unreadable`, `catalog_newer`, `manifest_unreadable` |

Scripts should look at the exit code and at `error.code`; `message` is for people. Fields may be added without changing `schema`; removing or changing one changes it.

Codes 5 and 6 are reserved for commands that will need Telegram: sign-in required, and archive in use by the app.
