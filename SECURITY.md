# Security policy

## Supported versions

Security fixes go into the latest release only. Before reporting, check that the problem is still there in the newest version on the [Releases page](https://github.com/Mik1810/GramVault/releases).

## Reporting a vulnerability

Please do not open a public issue for a security problem. Report it privately through GitHub instead: on the repository's **Security** tab, choose **Report a vulnerability**. Only the maintainers see the report.

Useful details:

- the version of GramVault and the system (Windows 10 or 11, or the Linux distribution and package: `.deb`, AppImage or Flatpak);
- what an attacker can do, and what they need first (access to the PC, to the Telegram account, to the channel);
- the steps to reproduce it.

Never include real phone numbers, login codes, two-step verification passwords, API credentials or session files: describe them, do not attach them.

You will get an answer as soon as possible. Once a fix is released, the report can be published with credit to you, if you wish.

## Scope

In scope: the GramVault app and its packages built from this repository, how it stores the session and the API credentials, what it writes to the channel and how it reads the channel back.

Out of scope: Telegram itself, its servers and its apps (report those to Telegram); the fact that files in the channel are not end-to-end encrypted, which is documented; problems that need someone already in control of your unlocked PC or your Telegram account.
