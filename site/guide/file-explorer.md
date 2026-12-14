# Archives in File Explorer <Badge type="info" text="Windows" />

Your archives can also appear as folders in Windows File Explorer, like OneDrive: every file is listed, and it downloads from Telegram the moment you open it.

## Turn it on

In [Settings](./settings), turn on **Show in File Explorer**. You need to be signed in to Telegram.

Each archive of your account becomes a folder in `C:\Users\<you>\GramVault`, named after its channel. The folders keep following the archive: a change made in the GramVault window shows up there within a few seconds.

Turning the setting off removes the folders from File Explorer. The files stay in your channels.

## Files on demand

A file not downloaded yet has a cloud next to its name and takes no space on your PC. Opening it downloads it, checks it against its SHA-256 fingerprint, and then opens it; a file that fails the check never opens. A downloaded file has a green check and opens at once, even offline.

::: warning GramVault must be running
Files not downloaded yet open only while GramVault is running. Files already downloaded open anytime. GramVault does not start with Windows: after a restart of your PC, open it once.
:::

## GramVault in the notification area

While the archives are folders in File Explorer, closing the window with the **X** only hides it: GramVault keeps running, so files keep opening. Its icon stays in the notification area next to the clock (it may be among the hidden icons, under the arrow).

- Click the icon to open the window again.
- Right-click it and choose **Quit GramVault** to close GramVault completely.
- Opening GramVault again from the Start menu brings back the window already running.

With **Show in File Explorer** off, the X closes GramVault as usual.

## Changing the archive from File Explorer

In the archive open in the GramVault window, File Explorer works as you expect:

| In File Explorer | In the archive |
| --- | --- |
| Rename a file or folder | Renamed |
| Move it to another folder of the same archive | Moved |
| Delete it, or move it out of the folder | Moved to the [trash](./trash), where you can restore it |
| Copy a file or folder in | Uploaded once it stops changing and no program has it open |
| Edit a file and save it | Uploaded as a new version once it is saved and no program has it open |

Every change goes through the same checks as in the window, and it appears in [Transfers](./transfers). If GramVault refuses a change, for example a name already taken, the folder goes back as it was within a few seconds and the window says why.

- Renaming and moving a file in one step is refused: do one, then the other.
- Temporary files that programs keep while working (such as `~$report.docx` or `.tmp` files) and hidden files are never uploaded.
- If the same file is changed on another PC and here, the version uploaded last becomes the current one. The earlier ones stay in its version history.

The other archives are read-only in File Explorer: renaming or deleting there is refused with "Access denied". Open an archive in the window to change it.

## In the navigation pane

On top of the folders, GramVault can appear in File Explorer's navigation pane, next to OneDrive, with your archives below it. Turn on **Show in the navigation pane** under **Show in File Explorer**, then restart GramVault.

GramVault is signed with its own certificate, not by a paid certificate authority. To show the entry, Windows has to trust that certificate on your PC:

- Turning the setting on asks once for administrator rights, to add the certificate to the computer's *Trusted People*, and installs a small package that gives GramVault the identity File Explorer needs. The certificate is not a certificate authority: it makes Windows trust only GramVault's package, nothing else.
- Turning it off asks for administrator rights again, removes the certificate, and removes the package when GramVault closes.

If you decline the administrator request, nothing changes. The setting is available only in GramVault installed with its installer.

## Uninstalling

Uninstalling GramVault removes the archive folders from File Explorer, the navigation pane entry and GramVault's certificate. The folder `C:\Users\<you>\GramVault` stays with the files already downloaded, since some may not be uploaded yet: delete it yourself once you no longer need it.

Only the Windows user who uninstalls is cleaned up. If other users of the same PC used GramVault, they can turn the settings off before it is uninstalled.
