# Common problems

Installing, starting and the system around GramVault. For problems with the archive itself (an interrupted upload, a missing file, a read-only archive) see [New PC and recovery](./recovery#common-situations).

## Windows <Badge type="info" text="Windows" /> {#windows}

### SmartScreen says the publisher is unknown

The installer is not signed yet. Click **More info**, then **Run anyway**. To check first that the file really comes from this project, [verify it](./getting-started#verify-the-installer) with the GitHub CLI. The copy in the [Microsoft Store](https://apps.microsoft.com/detail/9N2B5MHZ2V0S) is signed and shows no warning.

### The installer asks to download WebView2

On Windows 10 WebView2, the component that draws the window, may be missing: the installer downloads it from Microsoft. Windows 11 already has it.

## Linux <Badge type="info" text="Linux" /> {#linux}

### "No system keyring is available"

GramVault protects your session and API credentials with a key in the system keyring, and saves nothing without one. Desktops such as GNOME and KDE have it; minimal installs, some window managers and WSL may not. Install one and sign in to the desktop again:

- GNOME Keyring: `sudo apt install gnome-keyring` on Ubuntu and Debian, `sudo dnf install gnome-keyring` on Fedora;
- KWallet on KDE Plasma, usually already there.

### The window says it is waiting for the keyring

The keyring is locked: unlock it with its password when the system asks. If it asks at every start, the keyring password differs from your login password, or you log in automatically. Making the two passwords equal lets the desktop unlock it when you log in.

### The AppImage does not start

- Make it executable: `chmod +x gramvault-<version>-x86_64.AppImage`, or tick "Allow executing file as program" in the file's properties.
- It needs FUSE to run (`fusermount3`, from the `fuse3` package). Without it, start it with `--appimage-extract-and-run`.
- It needs glibc 2.35 or newer. On an older system use the `.deb` or the Flatpak.

### A film does not play

- With the `.deb`, install the decoders with `sudo apt install gstreamer1.0-libav`, then reopen GramVault.
- The AppImage plays files since version 1.11.1: with an earlier one, [update](./getting-started) or download the file.

### The Flatpak cannot see a file or a folder

The Flatpak runs in a sandbox: it reaches your Downloads folder directly and any other file through the system's file picker, so pick files with **Upload**, **Files** or drag them into the window. For downloads in another folder, choose it in [Settings](./settings#downloads) with the picker.

### License or notices do not open

They are text files: the system opens them with its text editor. A minimal system may have none; install one, such as GNOME Text Editor or Kate.

## Any system

### "GramVault is already open"

Another GramVault window is running on this PC, and only one can use the Telegram session. Close it, or look for it in the taskbar, and try again.

### GramVault does not connect to Telegram

If other sites work, your network may block Telegram. On the opening screen, click **It is taking longer than usual**, which appears after a few seconds, then **Use a proxy**; the sign-in page offers it too when there is no connection. You can also add one later in [Settings, Account](./settings#proxy).

### Telegram does not accept the API credentials

The setup goes back to the page of the codes. Check `api_id` and `api_hash` on [my.telegram.org](https://my.telegram.org), under "Development Tools", and paste them again; see [Your Telegram codes](./getting-started#api-credentials).

### A file is refused as too large

Files up to 2,000 MiB go as one document, and the PC needs free space at least equal to the file while it is uploaded. Larger files go in parts of 1,900 MiB, and the working copy is one part at a time. A file that would need more than 999 parts (about 1.85 TB) is refused.

### An upload stopped because the file changed

A file over 2,000 MiB is read from where it is, part by part, during the whole upload. If a program changed it meanwhile, the upload stops before sending the changed part. Wait until the file is finished, then upload it again; the parts already sent stay in the channel, unused.

## Reporting a problem

Every error has a closed **Details** box with a code and a technical note, and a **Copy** button: paste that into a [GitHub issue](https://github.com/Mik1810/GramVault/issues). GitHub issues are public, so never paste phone numbers, codes or API credentials. For a security problem, follow the [security policy](https://github.com/Mik1810/GramVault/security/policy) instead of opening an issue.
