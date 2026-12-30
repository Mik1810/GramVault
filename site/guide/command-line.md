# Command line <Badge type="tip" text="1.11+" />

`gramvault-cli` works on your archives without the window, for a script or a scheduled task: list the files, upload a folder every night, export and check a copy. It is installed with GramVault.

## How to call it

| Package | Command |
| --- | --- |
| Windows installer | `& "$env:ProgramFiles\GramVault\gramvault-cli.exe" archives` in PowerShell |
| `.deb` | `gramvault-cli archives` |
| AppImage | `./gramvault-<version>-x86_64.AppImage cli archives` |
| Flatpak | `flatpak run --command=gramvault-cli io.github.Mik1810.GramVault archives` |

The Microsoft Store version does not have it. The Flatpak sees only your Download folder: for another one add `--filesystem=/path` right after `flatpak run`.

## Commands

| Command | What it does | GramVault open |
| --- | --- | --- |
| `archives` | Lists the archives of this PC | Works |
| `list` | Lists the files and folders of an archive | Works |
| `verify-export` | Checks an exported folder, reading every file | Works |
| `download` | Downloads one file | Close it first |
| `export` | [Exports](./backup#export-the-archive) a folder or the whole archive, and checks it | Close it first |
| `upload` | Uploads files and folders, and waits until they are confirmed | Close it first |

```sh
gramvault-cli list --archive Documents --path /Photos --recursive
gramvault-cli upload --archive Documents --to /Photos sea.jpg Summer
gramvault-cli download --archive Documents --path /Photos/sea.jpg --to /backup
gramvault-cli export --archive Documents --to /backup
gramvault-cli verify-export /backup/GramVault
```

`--archive` takes the name or the id that `archives` prints.

## Good to know

- **No password in your scripts.** The commands use the sign-in of the app. If it is over, open GramVault, sign in and close it again.
- **Nothing is replaced.** `upload` skips a name the folder already has, and says so. `download` and `export` write beside what is there, with a numbered name.
- **One queue.** `upload` also sends the changes GramVault had left waiting, and says how many. An [import from your Saved Messages](./uploading#saved-messages) is left to the app.
- **Interrupted?** What an `upload` had queued is sent the next time, by the app or by another `upload`.
- **No preview pictures** for files uploaded this way: they show the icon of their type.

## In a script

Each command prints one JSON object and ends with a code: `0` is done, `1` means that something failed, was left out or did not match, `5` that you have to sign in, `6` that GramVault is open, `7` that Telegram cannot be reached. The progress goes to standard error, so it does not mix with the result.

Every field and code is in the [reference](https://github.com/Mik1810/GramVault/blob/main/docs/CLI.md).
