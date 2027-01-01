# Settings

Open **Settings** at the bottom of the folder tree. The connection state is shown at the top right. The sections are listed on the left; the top of each section says what its settings apply to: this PC, the open archive or your account. Move between sections with the mouse, or with the arrow keys once the list has the focus.

<img class="shot" src="/images/settings-general.png" alt="Settings, General section">

## General

These settings apply to this PC.

### Language

English or Italian. The change applies at once and is kept between launches. This guide and the website are in English.

### Appearance

Choose **Light**, **Dark** or **System**. The change takes effect immediately and is saved on this computer. **System** follows changes to the desktop appearance while GramVault is open. The default is **Dark**.

### Opening animation

On by default: at launch, silk parts over the logo and then over the window. It adds no waiting: the window opens as soon as the archive is ready. Turn it off to see only the logo and the loading. GramVault does the same by itself when animations are off in the system settings, or when the PC has no graphics card that can draw it smoothly.

<img class="shot" src="/images/opening.png" alt="The opening animation: silk around the GramVault logo">

### Text size

Choose **Small** (12 px), **Standard** (13 px), **Large** (15 px) or **Larger** (17 px) with the slider. Standard is the default. The change applies at once to the whole window and is saved on this computer. The height of the rows in the file list does not change: it has its own setting, below.

### List density

Choose **Compact** (28 px), **Standard** (32 px) or **Comfortable** (40 px) with the row height slider. Standard is the default. The choice applies to the file list and is saved on this computer.

### File previews

On by default: the grid shows your photos, one image of each video and the first page of each PDF. Choose **Fill the space** or **Whole picture**, or turn them off to see only icons. Previews are made when you upload a file and stay on Telegram, not on this PC. Encrypted archives only show icons.

### Show in File Explorer <Badge type="info" text="Windows" /> {#show-in-file-explorer}

Your archives as folders in File Explorer, with files that download when you open them; below it, **Show in the navigation pane** adds GramVault next to OneDrive. See [Archives in File Explorer](./file-explorer).

## Files and space

These settings apply to this PC.

### Downloads

Where downloaded and opened files are saved. Leave it empty to use the system Downloads folder, or type a full path or click **Browse…**, then **Save**. **Use the default** goes back to Downloads.

### Disk space

How much space Telegram's temporary copies take. GramVault keeps no copies of its own: downloads go straight to their folder. **Free up space** deletes Telegram's temporary copies: the files stay in the channel. See [Storage used](./storage).

## Sync

These settings apply to the open archive. See [Sync a folder](./sync).

## Archive

These settings apply to the open archive, named at the top of the section. With no archive open, the section asks you to open one.

### Archive space

What the archive's files take, worked out from the catalog on your PC:

- **Files**: how many files are outside the trash and their total size. Two identical files count twice; files deleted from the trash do not count.
- **In the trash**: the files in the trash and the space that emptying it would free.

### Export the archive

Copies every file into a folder you choose, for example on another disk. The progress and **Cancel** are here too. See [Backup and export](./backup#export-the-archive).

### Archive password

Only in an encrypted archive: **Change password** sets a new password. See [Encrypted archives](./encryption#change-the-password).

### Automatic checkpoints

A checkpoint is a full copy of the catalog saved in the channel. It makes rebuilding the archive on another PC fast, because GramVault reads the latest checkpoint and only the changes after it.

- **Automatic checkpoints**, on by default: GramVault saves one every 500 changes, while it is idle.
- The slider sets how often: every 100, 200, 500, 1,000 or 2,000 changes. More frequent checkpoints make recovery faster and use a little more space in the channel.
- The card shows when the latest checkpoint was made. **Create now** saves one immediately.

### Permanent deletion

**Permanent deletion from the trash**, off by default. When on, the trash can delete items for good, including their documents in the channel. See [Trash](./trash#deleting-for-good). It is a preference of this PC and applies to every archive.

## Account

Your Telegram account on this PC. To open another archive or create a new one, use the menu at the top of the folder tree (see [Files and folders](./files)).

- **API credentials** shows the `api_id` in use. **Change API credentials** signs out and reopens the page of the codes in the setup, after a confirmation.
- **Proxy for Telegram** connects GramVault to Telegram through a proxy, for networks that block it. See [below](#proxy).
- **Saved Messages**, off by default, lets you import files from your Saved Messages chat. See [below](#saved-messages).
- **Sign out of Telegram**: **Sign out** ends the session on this PC, after a confirmation. Your archives and files stay in the channel; you sign in again on the next launch.

### Saved Messages <Badge type="tip" text="1.10+" /> {#saved-messages}

While it is off, GramVault does not read your Saved Messages, and **Upload** offers only files and folders from your PC. Turn it on to [import files from that chat](./uploading#saved-messages). It is a preference of this PC.

**Import new files by itself**, below it and also off by default, [brings in the new files](./uploading#new-files) without you choosing them. Turning off **Saved Messages** turns it off too.

Turning it off cancels an import in progress, the file on its way included. Files already imported stay in the archive.

<img class="shot" src="/images/settings-account.png" alt="Settings, Account: the two switches of the Saved Messages">

### Proxy for Telegram <Badge type="tip" text="1.10+" /> {#proxy}

<img class="shot" src="/images/proxy.png" alt="Adding a proxy for Telegram">

Click **Add** and paste its link: the ones Telegram uses (`https://t.me/proxy?…`, `tg://socks?…`), or `socks5://` and `http://` addresses, also with `user:password@`. To type the details yourself, choose **MTProto**, **SOCKS5** or **HTTP**.

**Save** first tries to reach Telegram through the proxy, for up to ten seconds, then turns it on. If the proxy does not answer, check the details or choose **Save anyway**. One proxy is saved at a time. The switch turns it off and keeps it saved; **Change** and **Remove** do the rest.

While the proxy is on, GramVault never goes back to a direct connection by itself. If the proxy stops answering, the card says so: try another one or turn it off.

The proxy is only for Telegram: the check for new versions and the pages that open in your browser do not use it. It is encrypted on this PC like your API credentials, and signing out does not remove it.

Before you sign in, and when the opening takes long, **Use a proxy** lets you enter the same details. If the saved proxy cannot be read, GramVault does not connect: the opening screen says so, and a click on the message lets you enter another one or remove it.

## Maintenance

Checks for the open archive.

### Archive check <Badge type="tip" text="1.10+" /> {#archive-check}

<img class="shot" src="/images/settings-maintenance.png" alt="Maintenance: the archive check, with its three rows">

**Archive check** says how the archive is, in three rows with their last date:

| Row | What it tells |
| --- | --- |
| **List of files** | The catalog on your PC is in order. |
| **Presence on Telegram** | Every file is still in the channel, trash and earlier versions included. |
| **Content of the files** | What is on Telegram is what you uploaded. |

**Check** offers two kinds. **Quick** covers the first two rows and downloads nothing. **Full** also downloads every file, one at a time, compares it and deletes the downloaded copy: the menu says how much it downloads. It leaves the way to your own transfers, and if you stop it, the row keeps what was verified and offers to check the rest.

Open a row to see the files that are missing or damaged, and those not checked, for example because the network was lost. GramVault only reports them: it repairs and deletes nothing. The results are kept on this PC.

**Automatic check** runs a quick check every week or every month while GramVault is open; one that came due while it was closed starts later. It is off until you choose. You get a notice only if it finds a problem.

### Other tools

| Tool | What it does |
| --- | --- |
| **Try a restore** | Rebuilds the archive from Telegram in a test copy, as a new PC would, and compares it with the one on your PC. It says whether the two match and where the rebuild started (the latest checkpoint or the start); if they differ, it says how, in red. It can take a few minutes. |

**For bug reports** opens four detailed tools, useful when you report a problem:

| Tool | What it does |
| --- | --- |
| **Archive status** | Files and pending changes. Sends nothing. |
| **Check the channel** | Looks for changes on Telegram, uploads that stopped halfway and missing permissions. GramVault also runs it after every reconnection. |
| **Check the catalog** | Checks the catalog on your PC: folders, file contents and their copies, and the history of changes. Problems that may lose data are shown in red. Sends nothing and works offline. |
| **Complete uploads** | Sends pending changes now. It normally happens by itself; the changes waiting are listed in **Transfers**. |

## About

The version of GramVault, links to this guide, the privacy page and the source code, and the license and third-party notices installed with the app.

### Check for new versions

Off until you answer the question GramVault asks once, the first time it opens. When it is on, GramVault looks for a newer version at each launch and shows a notice in the bottom right corner; closing the notice hides it until the next version.

- **Windows installer and AppImage:** click the notice to download the new version. When it is ready, choose **Restart and update**: GramVault closes, installs it and starts again. Windows asks for permission once. If a transfer is in progress, GramVault waits for it to finish. **Later** keeps the current version until the next launch.
- **.deb and Flatpak:** the notice opens the [Download](../download) page; install the new package as the first time.

See [Privacy](../privacy#new-versions).
