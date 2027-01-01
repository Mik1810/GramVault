# Changelog

All notable changes to GramVault are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions are published on the [Releases page](https://github.com/Mik1810/GramVault/releases).

## [Unreleased]

### Added

- **Sign in with a QR code.** The sign-in page shows a code: scan it from Telegram, in Settings > Devices > Link Desktop Device. You can still use the phone number, one click away.
- **Cancel an upload while its folder is still being read.** The notice at the bottom and the Transfers page show each upload as one item, with its own Cancel button. Files already on Telegram stay in the archive.

### Changed

- **New first setup**, with one thing to do on each page. It shows what to press on my.telegram.org to get your codes, and opens the archive as soon as it is ready. You see the same pages when you sign in again or change archive.
- **The list of your channels** shows their photo, or their initials in Telegram's colors, and the date of the last message. One click opens the archive.
- **The recovery key of a new encrypted archive** has a page of its own in the setup, with a button to copy it.

### Fixed

- An archive in a channel with very many messages opens again. Beyond about 20,000 messages it could stop opening, and beyond about 10,000 a new PC could say that the channel had no archive. Nothing was lost in the channel.
- When the session is ended from the phone, GramVault goes back to the sign-in page by itself. Before, the start page could go on waiting forever.
- On Windows, password boxes show one eye button instead of two.

## [1.11.1] - 2026-12-31

### Added

- **Watch and listen in the AppImage** too, as in the other packages. It carries its own decoders, so there is nothing to install; the file grows to about 160 MB.

### Fixed

- On Linux, after a jump, Ogg and Opus files could stand still or go on from another place.
- On Linux, GramVault now closes at once also while it waits for you to unlock the keyring; before, it stayed open until you did.
- On Linux, the last file of the list can be clicked also when the list scrolls sideways; before, the scrollbar covered it.

## [1.11.0] - 2026-12-30

### Added

- **Import new files by itself**, in Settings, Account, off by default: the files you send to your Saved Messages from then on go into the archive you turn it on for, while GramVault is open with that archive. Nothing is ever written in that chat.
- **Commands for scripts:** `gramvault-cli`, installed with GramVault, lists your archives and their files, uploads, downloads, exports and checks an export, with a JSON result and documented exit codes. It uses the sign-in of the app, so no password goes in a script. It comes with the Windows installer, the `.deb`, the AppImage and the Flatpak, not with the Microsoft Store version. [How to use it](https://mik1810.github.io/GramVault/guide/command-line).

### Changed

- **New folder icons:** a folder with something inside shows a sheet, an empty one does not. **Saved Messages** has a bookmark and is always the first folder of the archive, whatever the order.
- **Import from Saved Messages** puts the files in a folder of their own, **Saved Messages**, at the top of the archive and in blue. The first import makes it, or uses the one you already have; **Change** in the window chooses another folder, or makes a new one.

### Fixed

- The list of the Saved Messages asks Telegram only for messages with files, so a chat full of texts and links no longer slows it down.
- A change interrupted before reaching Telegram no longer blocks the changes after it.

## [1.10.0] - 2026-12-29

### Added

- **Archive check** in Settings, Maintenance. A quick check looks at the list of files and at whether each one is still on Telegram, without downloading anything; a full one also downloads every file and compares its content. Missing, damaged and unchecked files are listed apart, each check shows its date, and one that was stopped goes on with what is left. It can run by itself every week or every month while GramVault is open; nothing is ever repaired or deleted (#124).
- **Proxy for Telegram**, for networks that block it: MTProto, SOCKS5 or HTTP, from a link or typed by hand. It is in Settings, Account, and also on the opening screen and before the sign-in. GramVault tries it before saving it, keeps it encrypted on this PC, and never goes back to a direct connection by itself.
- **Import from Saved Messages**, off until you turn it on in Settings, Account: before that GramVault does not read that chat, and turning it off cancels an import in progress. **Upload**, **Saved Messages** then lists the files of your Saved Messages, newest first, and brings the ones you choose into the open folder, from a list or a grid with thumbnails. It runs in the background, as one row in Transfers with its progress and the time left, can be paused, and goes on after GramVault is closed. Names can be changed first; the originals stay on Telegram. Files sent as documents are downloaded once and then copied by Telegram itself, with nothing to upload; encrypted archives, photos, videos and audio are uploaded.
- **Folder sizes**: the list shows how much each folder holds, subfolders included, and the Details pane also says how many files. Trash and earlier versions are not counted.
- **Exports resume by themselves**: after closing GramVault, or when the drive was disconnected, an export goes on from where it was.

### Changed

- **What a sync changes** is shown by folder, in a list or a grid with thumbnails made from the files on this PC and not kept. Skipped files are in one line that opens.
- **Two PCs wrote at the same time** has the same list and grid with thumbnails, by folder. The changes that cannot be recovered are at the end, with the reason.
- Adding a folder to sync, choosing where it goes in the archive and what it leaves out are in clearer windows.
- **Upload** is one button in the toolbar, with a menu for files, a folder or the Saved Messages.
- **Export** moved from the toolbar to Settings, Archive. The export is started, followed and cancelled there.

### Fixed

- A file deleted from the channel while GramVault was closed is now found: the check asks Telegram's servers instead of trusting what this PC remembers (#124).
- An export says it is complete only when every file is there and matches its fingerprint; otherwise the notice names the files that are missing or different. Before, it always reported success (#122).
- A notice about something that ended while Settings was open is shown when you go back to the files, and one already closed does not come back.
- If the connection drops while you open a file or export the archive, GramVault keeps responding. The export resumes when the connection is back; opening a file stops after two minutes with a clear message (#136).
- GramVault keeps responding while a large file is written and checked at the end of a download or an export. Before, it could stop answering for many seconds.
- GramVault keeps responding when the folder of a download or an export is on a network drive that does not answer, as when that computer is off. A queued download, or an export already started, goes on when the folder is back. Cancelling or closing the archive meanwhile leaves no incomplete file (#137).
- The same for synced folders and uploads from a network drive. A sync whose folder is out of reach stops and says so, and the automatic one tries its files again later; before, it called them changed and could skip them.
- GramVault keeps responding while a folder with thousands of files is being queued for upload; before, it stopped answering until all of them were. If it is closed meanwhile, the rest is queued when the archive opens again.
- Uploading many files no longer makes GramVault stop responding for several seconds at a time.
- A file whose upload was cancelled halfway can be uploaded again. Before, it stayed on "Preparing the file" for ever; files already stuck this way start again.
- **Cancel** and the other commands no longer wait up to ten seconds while large files are uploaded.
- With several files uploaded together, Transfers shows the progress of each one. Before, it said "Checking on the channel" while they were still being sent.
- During an export of many small files GramVault keeps responding, and queued downloads no longer wait for the export to end.

## [1.9.0] - 2026-12-26

### Added

- **Earlier versions of a file**: the clock icon in the Details pane, or Versions in the right-click menu, lists them with date and size. Restore one without uploading it again, or download a copy with its date in the name. Synced folders on this PC do not upload the replaced content again.
- **Cancel a running download** from Transfers, not only one that is waiting: it stops at once and the part already downloaded is deleted.
- **Grid view**: the new View button shows files as a list, or as small or large icons, and sets the order. Point at an icon for its type, size, upload date and state. The choice is kept for every folder.
- **Photo, video and PDF previews** in the grid, for files uploaded from now on; a PDF shows its first page. They stay on Telegram with the file, not on this PC. In Settings, General, choose whether they fill the space or show the whole picture, or turn them off. Encrypted archives keep their icons, and so do videos uploaded from Linux.
- **A new opening**: at launch, silk parts over the logo and then over the window, without making you wait. Turn it off in Settings, General, Opening animation to see only the logo and the loading.

### Changed

- The catalog on this PC moves to a new format when the archive opens: an earlier GramVault can no longer open it.
- Opening another archive shows the logo and the loading instead of a card.

### Fixed

- In File Explorer, a downloaded file follows a newer version of the same size, and one that is only renamed is no longer downloaded or uploaded again.
- "Free up space" in File Explorer now removes the file's content from this PC; it stays in the archive. Files changed here are left alone.
- "Always keep on this device" in File Explorer now downloads the files, one at a time, instead of waiting for them to be opened.
- On Linux the window no longer grows a little each time it opens, and no window opens larger than its screen.
- On Linux in VirtualBox or VMware with 3D acceleration, icons are no longer missing and notices no longer turn black.
- Downloading a file stored in parts, the bar no longer jumps to 100% and back between two parts.
- Uploading a file stored in parts, the bar counts the whole file instead of starting again at each part, and stays while a part is checked.
- Cancelling an upload while it is being sent no longer leaves its copy on this PC, where large ones could make later uploads fail for lack of space.
- Opening another archive during a download no longer leaves its progress behind; the download goes on when its archive opens again.
- **Watching on Linux**: playing a film again after its end no longer leaves a temporary copy on the PC until you close it, and "Arriving from Telegram" no longer stays over a film that is playing.

## [1.8.0] - 2026-12-25

### Added

- **Watch and listen without downloading first** (Windows, and Linux with the .deb or the Flatpak; the AppImage only downloads): select a video or a piece of music and press Watch or Listen in the Details pane. The film can fill the window, and nothing is kept on the PC afterwards. Files stored in parts and encrypted archives too.

### Fixed

- A checkpoint, automatic or asked for, no longer keeps the app waiting while it is uploaded, and a slow connection gets longer to finish a large one.
- Queued uploads and downloads keep moving while the window asks the app for something often.
- After a large upload, the periodic channel check no longer keeps the app waiting while it reads the whole file back; the queue verifies it in the background.

## [1.7.1] - 2026-12-23

### Added

- **Exclusions for synced folders**: choose subfolders and file extensions that are not synced. What is already in the archive stays there.

## [1.7.0] - 2026-12-23

### Added

- **Automatic sync**: turn it on for a synced folder and GramVault uploads its new and modified files shortly after opening and every 15 minutes, without a preview. A folder where most files changed at once pauses until you look.
- A renamed or moved file is renamed or moved in the archive too, without uploading it again.
- The progress of a sync advances by bytes and shows the file being sent, the speed and the time left; a mark on the Settings button says when a sync runs or waits.

### Fixed

- The "..." menu near the bottom of the window opens upwards instead of running off it.
- The Microsoft Store page lists Italian among the languages.

## [1.6.0] - 2026-12-22

### Added

- **Sync a folder**: in Settings, Sync, choose a folder of this PC and copy its new and modified files into the archive with Sync now, after seeing what changes. Nothing is ever deleted, on the PC or in the archive.

### Fixed

- Uploading or importing more than about 4 GB at once no longer fails files for lack of temporary space: they wait for earlier uploads to finish.
- A folder upload that fails or is cancelled no longer leaves its files waiting in the queue for ever.
- Downloading a file uploaded since GramVault was opened no longer shows several times its size in the progress bar.
- A long upload no longer brings up a false "channel unreachable": the automatic check of the channel now waits until nothing is being sent.

## [1.5.0] - 2026-12-21

### Added

- **Updates from the app**: with the Windows installer and the AppImage, the new-version notice downloads the new version and installs it when you choose **Restart and update**, once the transfers in progress have finished. Each package has two signatures, one post-quantum (SLH-DSA) and one Ed25519, and GramVault installs it only if both are valid. The .deb and the Flatpak keep opening the download page. Version 1.4.3 and earlier must be updated by hand one last time.

## [1.4.3] - 2026-12-20

### Added

- **New versions**: GramVault asks once whether to check for updates. When the check is on, it looks on GitHub for a newer version at each launch and shows a notice that opens the download page. Nothing is downloaded or installed by itself; the switch is in Settings, About.

### Changed

- **Notices** at the bottom right of the window all have the same width.

## [1.4.2] - 2026-12-19

### Added

- **Delete superseded checkpoints**, a new switch in Settings, off by default. After each new checkpoint it deletes the older copies of the catalog from the Telegram channel and always keeps the two newest complete ones; if one of those is not whole, nothing is deleted.
- **One GramVault at a time on Linux**: opening it again brings the open window forward. If it is still closing, the new one waits for it to finish instead of finding your session in use. `gramvault --quit` closes it cleanly, as on Windows.
- **Text size** in Settings, General: Small, Standard, Large or Larger. It applies to the whole window at once and is kept on this PC.
- **Select by dragging a rectangle**, as in File Explorer: drag from an empty spot of the list, or from a row outside its name and icon (the empty part of the Name column too), over the items to select; hold Ctrl to add them to the selection. The list scrolls by itself at its top and bottom edges. A click on an empty spot clears the selection.
- **Right-click menu in the file list**: open, download, rename, delete and details on the selected items; new folder, upload, paste and refresh on an empty spot; restore and delete forever in the trash. The menu key and Shift+F10 open it from the keyboard.
- **The window remembers its size and place**: GramVault opens as you left it, maximized if it was. A window left on a screen that is no longer there opens centred on the main one. On Linux with Wayland only the size and the maximized state come back, because Wayland places windows itself.
- **Show the password**: every password box (the API hash, your Telegram password, the archive password and its recovery key) has an eye button that shows what you typed.
- **Paste files to upload them**: copy files or folders in File Explorer or in your Linux file manager, then press Ctrl+V in GramVault; they upload into the open folder, as if you had dropped them there. In a text field Ctrl+V still pastes text.
- **Uploads show up at once**: a file you upload appears straight away in its folder, already in the place the chosen order gives it, with the status “Uploading”, and stays there when Telegram confirms it. Until then it cannot be opened, moved or deleted. Before, nothing showed until the whole upload was done.

### Changed

- **Rebuilding an archive is faster**: the changes after the latest checkpoint download several at a time. On a test archive, 62 changes went from 25 to 8 seconds.
- **Automatic checkpoints follow the size of large archives**: the frequency in Settings is now the minimum. For a large archive a checkpoint comes after more changes, so big copies of the catalog are not uploaded every few hundred changes; Settings says when this happens. Archives up to tens of thousands of files see no difference.
- **TDLib 1.8.72**, the Telegram library, instead of 1.8.69: it checks the files it receives, handles upload errors better and reads its local database more carefully. Your session and archives carry over, and an older GramVault still opens them.
- **Try a restore** in Settings says in words whether the archive rebuilt from Telegram matches the one on this PC, and where the rebuild started; if they differ, it says how.

### Fixed

- **Opening a file on Linux** starts only its default application. From the AppImage, a PDF could open in two programs at once; files and web pages now open with the desktop's own association, without the AppImage's own settings.
- **Dropping files on the list** shows a whole frame around it with “Drop to upload to …” in the middle; the top edge used to be hidden under the column headers. Selecting with the mouse no longer leaves a white frame around the list, and in search results or the trash a drop or Ctrl+V says to open a folder.
- **The list density slider can be dragged on Linux**; before, only clicking an option moved it.
- **Settings in a maximized window** stay centred instead of sitting against the section list with an empty band on the right.

## [1.4.1] - 2026-12-13

### Added

- **Resizable Details pane**. Drag its left edge to make it wider or narrower, like the sidebar; the width is kept on this PC.

### Changed

- **Settings** are grouped into sections listed on the left (General, Files and space, Archive, Account, Maintenance, About); each section says whether it applies to this PC, the open archive or your account. Maintenance offers **Check the archive** and **Try a restore**; the detailed tools are under **For bug reports**.

### Fixed

- The Details pane no longer jumps when you move between files: the name always takes two lines, and a longer one ends with an ellipsis and shows in full in its tooltip.
- The Windows installer is entirely in English, and the image on its first and last page no longer has a light border.

## [1.4.0] - 2026-12-13

### Added

- **Two PCs writing at the same time**. When two PCs change the same archive together, the archive no longer stays read-only for good: the change that reached Telegram first wins. The PC left behind shows **This copy is out of date** and realigns with one button; the operations still in progress there are cancelled.
- **Changes left out**. After a realignment, **Two PCs wrote at the same time** lists the changes of this PC that did not make it into the archive and puts back the ones you choose, giving a number to a name already taken. The list stays in Transfers for a week.
- **Search inside names**. A search also lists the names that contain the text further on, below **Containing**, with the matching part highlighted.
- **Resizable sidebar**. Drag its edge to make it wider or narrower; Transfers and Trash always stay in view, and a deep folder branch scrolls sideways instead of hiding the names.
- **Check the catalog** and **Archive space** in Settings: a read-only check of the catalog on this PC, and the space taken by the files and by the trash.
- A progress bar with the time left while an archive is rebuilt.
- `gramvault.exe --quit` closes a running GramVault from the command line.

### Changed

- An open archive picks up by itself the changes made on another PC, a few seconds after they reach Telegram.
- Rebuilding an archive starts from its newest checkpoint and downloads only the later changes, so it is much faster. After a realignment GramVault makes a new checkpoint by itself.
- Downloads are checked and saved straight in the chosen folder; GramVault no longer keeps its own cache of downloaded files.
- **Open** checks the file again every time, for files up to 1 GB.
- Settings offer a Light, Dark or System appearance and three row heights; the file list works fully from the keyboard.
- Archives that changed at the same time on two PCs open read-only in GramVault 1.3.0 and earlier: update every PC that uses them.

### Fixed

- Search ignores upper and lower case in every language.
- Very long names are shortened correctly when downloading, and copies of the same name get the next free number.
- The file list no longer mixes pages of two folders, and files dropped while a folder is still loading are not uploaded to the previous one.
- The download queue resumes after GramVault is opened again.
- A notice about an archive no longer stays on screen after opening another one.

## [1.3.0] - 2026-12-09

### Added

- **Encrypted archives**. When creating an archive, turn on **Encrypt this archive** to protect files, names and catalog changes on your PC before uploading them to Telegram. Large files are encrypted one part at a time.
- **Recovery on another PC**. Open an encrypted archive with its password or recovery key. GramVault protects the key locally with Windows DPAPI or the Linux keyring. You can change the password in Settings without uploading the files again.

### Changed

- A channel holding an archive of a newer version of GramVault now says so and asks to update GramVault, instead of saying that the archive cannot be verified.
- Existing archives still open as before. Update GramVault to 1.3.0 or later on every PC that needs to open an encrypted archive.

## [1.2.0] - 2026-12-06

### Added

- **Files over 2 GB**: a file larger than 2,000 MiB is uploaded in parts of 1,900 MiB, `name.001`, `name.002` and so on, up to 999 parts (about 1.85 TB). The parts go one at a time and an interrupted upload resumes at the next part; download, open, export and the File Explorer folders rebuild the file and check it by SHA-256. Joined in order, the parts are the original file even without GramVault.

### Changed

- An archive holding a file in parts opens read-only in GramVault 1.1.0 and earlier, as changes from a newer version: update every PC that uses it.
- Files opened from the File Explorer folders no longer leave Telegram's temporary copy behind.

## [1.1.0] - 2026-12-05

### Added

- **Archives in File Explorer** (Windows, off by default): Settings, Show in File Explorer shows every archive as a folder in `C:\Users\<you>\GramVault`. Files download from Telegram when you open them and are checked by SHA-256.
- Changes made there reach the archive open in the window: rename, move, delete (to the trash), new files and folders are uploaded, edited files become new versions. The other archives are read-only.
- **Show in the navigation pane**: GramVault next to OneDrive, with your archives below it. GramVault trusts its own certificate on your PC (one administrator prompt) and installs a small package.
- **Notification area icon** (Windows): while the folders are on, the X hides the window and the icon brings it back or quits. Opening GramVault again brings back the window already running.

### Changed

- Files in OneDrive and other cloud folders can be uploaded: only symbolic links and junctions are still skipped.
- Uninstalling on Windows removes the folders, the navigation pane entry and the certificate. Your GramVault folder stays.

## [1.0.0] - 2026-12-04

The first stable release. Every 1.x version opens the archives made by any earlier version, from 0.1.0 on: the channel format (protocol v1) and the local catalog are covered by compatibility tests, and [COMPATIBILITY.md](https://github.com/Mik1810/GramVault/blob/main/docs/COMPATIBILITY.md) says what is guaranteed.

In short, since 0.1.0: a file explorer on a private Telegram channel with folders, search, trash, transfers that survive restarts, rebuilding on a new PC and export; English and Italian; Windows (MSI) and Linux (`.deb`, AppImage, Flatpak).

### Added

- **Common problems** page in the guide: SmartScreen, the Linux keyring, the AppImage and FUSE, the Flatpak sandbox, refused credentials and how to report a problem.
- **Security policy** (`SECURITY.md`): security problems are reported privately through GitHub.

### Changed

- Releases are no longer marked as pre-releases, and Settings, About no longer shows "pre-release".
- The README and the guide describe Windows and Linux alike.

## [0.3.0] - 2026-12-04

### Added

- **Flatpak** for any Linux distribution with Flatpak, released next to the `.deb` and the AppImage. It runs in a sandbox with access to the network, the system keyring and the Downloads folder; other files go through the system's file picker.
- **Linux:** GramVault follows the network through NetworkManager, as it does on Windows: when the connection comes back, transfers resume at once instead of waiting for Telegram's own retry.

### Fixed

- **Linux:** files picked or dropped from a folder reached through a symbolic link (as on Fedora Silverblue, where `/home` is one) upload instead of failing with "it changed while being prepared".

## [0.2.1] - 2026-12-04

### Added

- **AppImage** for Linux distributions other than Ubuntu and Debian, with glibc 2.35 or newer (Fedora, Arch, openSUSE and others), released next to the `.deb`.

### Changed

- Copies marked "To check" are verified in the background as soon as the archive is open, in small batches, until none is left; opening the archive no longer waits for them.
- The program is now called `gramvault` (`gramvault.exe` on Windows, `/usr/bin/gramvault` on Linux).

### Fixed

- At launch the window opens dark and goes straight to the saved archive, without an empty frame or a series of loading screens, and never shows the archive choice for an instant.

## [0.2.0] - 2026-12-04

### Added

- **Linux:** a `.deb` package for Ubuntu 22.04, Debian 12 and later (x86_64), released next to the MSI. Session and credentials are protected with a key in the system keyring (GNOME Keyring, KWallet); without a keyring GramVault saves nothing rather than saving it unprotected. Files are picked with the desktop's own file picker.
- **English interface.** GramVault speaks English and Italian, starts in the language of the system and can be switched on the Welcome page of the setup or in Settings. Dates, numbers and sorting follow the chosen language.
- **Error details:** every error explains what to do and has a closed Details box with a code and a technical note, and a Copy button for reports.
- **About** card in Settings with the version, the Telegram notice, the license and links to the guide, the privacy page, the source code and the third-party notices.
- Guide website in English at [mik1810.github.io/GramVault](https://mik1810.github.io/GramVault/), with getting started, everyday use, settings, storage, backup, recovery and privacy pages.

### Changed

- The archive switcher at the top of the folder tree is the only place to open another archive or create a new one, with a small New archive window.
- The description of a new archive's channel is written in the chosen language.
- The README is rewritten for users, in English.

## [0.1.1] - 2026-12-02

### Fixed

- Installer: the license page shows whole paragraphs with even spacing, instead of broken lines and double gaps.

### Changed

- Releases no longer attach a `SHA256SUMS.txt` file or list checksums in the notes: GitHub shows the SHA-256 of every asset, and the build provenance attestation stays.

## [0.1.0] - 2026-12-02

First pre-release.

### Added

- **Installer:** a per-machine MSI for Windows 10 and 11 with the pinned TDLib libraries, the license and the third-party notices.
- **First-launch setup** in five steps: welcome notes, the user's own Telegram API credentials (encrypted with Windows DPAPI), sign-in with code and two-step password, creating or choosing the archive, ready.
- **File explorer:** folders, folder tree, address bar, columns sorted by the catalog, details pane, multiple selection, keyboard shortcuts and a list that stays smooth with 100,000 files.
- **Upload** by drag and drop or with Upload file and Upload folder, with SHA-256 fingerprints, deduplication of identical content and resumable folder imports.
- **Download and open** with verification against the fingerprint, a 1 GB cache of verified files and a queue of downloads.
- **Rename, move, trash and restore**, also for whole folders, as resumable jobs; optional permanent deletion from the channel.
- **Search** by name prefix across the whole archive, also offline.
- **Transfers page** with the state of every pending change, retry and cancel, and resumption after a restart.
- **Recovery:** every change is recorded in the channel; the catalog can be rebuilt on a new PC from the latest checkpoint and the changes after it.
- **Automatic checkpoints** every 500 changes by default, adjustable in Settings.
- **Channel check** after every reconnection, with a readable report.
- **Export** of the whole archive to a folder with a verifiable manifest.
- **Settings:** download folder, disk space, permanent deletion, checkpoints, account and channel, maintenance tools.
- **Window** that adapts like File Explorer at any width and display scale.

### Notes

- Files are stored in the user's own Telegram channel without end-to-end encryption.
- Files larger than 2,000 MiB are refused.
- One PC at a time can edit an archive.
- The interface is in Italian; an English version is planned.

[Unreleased]: https://github.com/Mik1810/GramVault/compare/v1.4.3...HEAD
[1.4.3]: https://github.com/Mik1810/GramVault/compare/v1.4.2...v1.4.3
[1.4.2]: https://github.com/Mik1810/GramVault/compare/v1.4.1...v1.4.2
[1.4.1]: https://github.com/Mik1810/GramVault/compare/v1.4.0...v1.4.1
[1.4.0]: https://github.com/Mik1810/GramVault/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/Mik1810/GramVault/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/Mik1810/GramVault/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/Mik1810/GramVault/compare/v1.0.0...v1.1.0
[1.0.0]: https://github.com/Mik1810/GramVault/compare/v0.3.0...v1.0.0
[0.3.0]: https://github.com/Mik1810/GramVault/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Mik1810/GramVault/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Mik1810/GramVault/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/Mik1810/GramVault/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/Mik1810/GramVault/releases/tag/v0.1.0
