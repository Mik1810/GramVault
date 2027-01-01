# Getting started

## What you need

- Windows 10 or 11, 64-bit. On Windows 10 the installer downloads Microsoft WebView2 if it is missing; Windows 11 already has it.
- Or Linux, 64-bit, with a system keyring such as GNOME Keyring or KWallet (desktops have one): the `.deb` package for Ubuntu 22.04, Debian 12 or later and their derivatives, the AppImage for other distributions with glibc 2.35 or newer, such as Fedora, Arch or openSUSE, or the Flatpak on any distribution that has Flatpak.
- A personal Telegram account. A bot is not needed.
- A few minutes to create your own Telegram API credentials, explained below.

## Install on Windows

There are two ways. Use one of them, not both.

**From the Microsoft Store.** Open [GramVault in the Store](https://apps.microsoft.com/detail/9N2B5MHZ2V0S) and select **Get**. Microsoft signs the package, so there is no SmartScreen warning, and the Store keeps GramVault up to date. It gets the releases that add features (1.7.0, 1.8.0); small fixes in between reach it with the next one. On a PC that never had the installer, uninstalling the Store copy also deletes its data on the PC: your files stay on Telegram, and you sign in again after reinstalling.

**With the installer**, always the newest version:

1. Open the [Releases page](https://github.com/Mik1810/GramVault/releases) and download `gramvault-<version>-x64.msi`.
2. Open the file. GramVault installs for every user of the PC, in `Program Files\GramVault`, and Windows asks once for administrator rights.
3. At the end, leave **Launch GramVault** ticked and click **Finish**. The installer is in English; the app follows the language of Windows.

::: warning Windows SmartScreen
The installer is not signed yet, so SmartScreen may say the publisher is unknown. Click **More info**, then **Run anyway**. To check first that the file really comes from this project, see [Verify the installer](#verify-the-installer).
:::

## Install on Linux

1. Open the [Releases page](https://github.com/Mik1810/GramVault/releases) and download `gramvault-<version>-amd64.deb`.
2. In a terminal, from the folder where you saved it:

   ```bash
   sudo apt install ./gramvault-<version>-amd64.deb
   ```

   apt also installs what GramVault needs, such as WebKitGTK.
3. Start **GramVault** from the applications menu.

On other distributions, download `gramvault-<version>-x86_64.AppImage` instead, make it executable and run it:

```bash
chmod +x gramvault-<version>-x86_64.AppImage
./gramvault-<version>-x86_64.AppImage
```

The AppImage carries its own libraries and needs only FUSE, present on most desktops (`fusermount3`), and a system keyring. It does not add itself to the applications menu.

With Flatpak, already present on Fedora, Linux Mint and many other distributions, download `gramvault-<version>-x86_64.flatpak` and install it:

```bash
flatpak install --user ./gramvault-<version>-x86_64.flatpak
```

Flatpak also fetches the GNOME runtime from Flathub the first time. Then start **GramVault** from the applications menu. The Flatpak runs in a sandbox: it reaches your Downloads folder and the system keyring, and any other file only through the system's file picker.

The first time GramVault saves your credentials, the system keyring may ask you to unlock it or, if you have none yet, to choose its password.

## First launch

On first launch GramVault opens a setup with five sections on the left and **Back** and **Next** at the bottom. You can go back at any time before the archive is created.

### 1. Welcome

<img class="shot" src="/images/setup-welcome.png" alt="The Welcome page of the setup">

Choose English or Italian at the top of the page. The welcome page explains that GramVault uses the Telegram API, that you can turn on encryption when creating a new archive and that Telegram deletes accounts that stay inactive.

### 2. API credentials

<img class="shot" src="/images/setup-credentials.png" alt="The API credentials page of the setup">

Telegram asks every app that uses its API for an `api_id` and an `api_hash`. They are free and belong to you. GramVault does not ship any of its own.

1. Sign in to [my.telegram.org](https://my.telegram.org) with your phone number. The confirmation code arrives in your Telegram app.
2. Open **API development tools**. The first time, Telegram asks you to create an app. Fill in:

   | Field | What to enter |
   | --- | --- |
   | App title | Any name, for example "My archive" |
   | Short name | 5 to 32 letters or digits, no spaces, for example "myarchive" |
   | Platform | Desktop |

   The other fields are optional. Then click **Create application**.
3. Copy **App api_id** and **App api_hash** into GramVault and click **Next**.

GramVault checks the format straight away. Telegram checks the pair itself on the next page, when GramVault asks for the QR code or sends your number: if it refuses them, the setup goes back to this page with a message. The credentials are encrypted for your user account, by Windows or on Linux with the system keyring, and saved only on this PC.

### 3. Sign in

<img class="shot" src="/images/setup-signin.png" alt="Signing in: the phone number, and a QR code to scan">

Sign in in one of two ways:

- **With your number.** Enter it, then the code Telegram sends to your app.
- **With the QR code.** On your phone, open Telegram, go to **Settings**, **Devices**, **Link Desktop Device** and scan the code on the page. It renews by itself while the page is open.

If you use two-step verification, GramVault then asks for its password. The session stays on your PC, so you do not sign in again after a restart.

Scan only a code you opened yourself in GramVault: whoever shows you the code gets into your account.

If your network blocks Telegram, click **Use a proxy** under the phone number: see [Proxy for Telegram](./settings#proxy).

### 4. Archive

<img class="shot" src="/images/setup-archive.png" alt="Choosing the archive">

- **Create a new archive**: GramVault creates a private channel with the name you choose and posts a small message that marks it as an archive. Turn on **Encrypt this archive** to [set a password and save the recovery key](./encryption#create-an-encrypted-archive).
- **Use a channel you already have**: lists the channels you own. A channel that already holds a GramVault archive is rebuilt on this PC; an empty channel is prepared as a new archive.

### 5. Ready

<img class="shot" src="/images/setup-ready.png" alt="The archive is ready">

The archive is open. Click **Open GramVault**. On later launches GramVault reopens this archive by itself.

## Your first upload

<GuideVideo src="/media/upload.mp4" poster="/images/upload-poster.png" label="Dragging a file into the window uploads it" />

Drag a file or a folder from File Explorer, or your Linux file manager, into the GramVault window, or use **Upload** in the toolbar. The progress bar shows the transfer; when Telegram confirms it, the file is part of the archive. More in [Uploading](./uploading).

## Verify the installer

Every installer is built by GitHub Actions from the public repository, and GitHub records where it came from. With the [GitHub CLI](https://cli.github.com/) you can check it, in PowerShell from the folder where you saved it; replace `x.y.z` with the version you downloaded:

```powershell
gh attestation verify .\gramvault-x.y.z-x64.msi -R Mik1810/GramVault
```

On Linux, the same for the package:

```bash
gh attestation verify ./gramvault-x.y.z-amd64.deb -R Mik1810/GramVault
gh attestation verify ./gramvault-x.y.z-x86_64.AppImage -R Mik1810/GramVault
gh attestation verify ./gramvault-x.y.z-x86_64.flatpak -R Mik1810/GramVault
```

The SHA-256 of each file is also shown next to it on the release page.

## Updating and uninstalling

With the [check for new versions](./settings#check-for-new-versions) on, the Windows installer and the AppImage update from the app. Otherwise, to update, download the new installer and open it: it replaces the installed version and keeps your data and archive. To uninstall, use Windows Settings, Apps. On Linux, install the new package with `sudo apt install` in the same way, and uninstall with `sudo apt remove gramvault`. The AppImage is a single file: replace it with the new one, or delete it to uninstall. The Flatpak updates with `flatpak install --user` of the new file and uninstalls with `flatpak uninstall io.github.Mik1810.GramVault`. Uninstalling does not delete your data folder or the files in the channel; see [Privacy](../privacy#removing-everything).
