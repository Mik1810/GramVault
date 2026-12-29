# Transfers

**Transfers**, in the folder tree, shows everything that is moving between your PC and Telegram. The number next to it counts what is still pending.

## In progress

Every change that is not yet confirmed has a row: uploads, new folders, renames, moves, trash and restore. Its state is one of:

| State | Meaning |
| --- | --- |
| **Queued** | Waiting for its turn. |
| **Preparing the file** | GramVault is making the working copy of a file and computing its fingerprint; for a file in parts, it is reading the file to compute the fingerprints of its parts. |
| **Sending to Telegram** | The bytes are being uploaded. For a file in parts the row says which part is going (**part 2 of 3**), and the bar covers the whole file. |
| **Confirming on the channel** | GramVault is recording the change in the channel. |
| **Checking on the channel** | A send got no answer; GramVault looks for it in the channel before trying again, so nothing is sent twice. |
| **Retrying** | A temporary problem, such as the network; it retries by itself. |
| **Failed** | The change cannot be applied as it is; the reason is shown. |

On a row that failed or is still waiting you can:

- **Retry** queues the same change again, checked against the current state of the archive;
- **Cancel** stops it before it is confirmed. A file that already reached the channel is left untouched.

Downloads in progress and waiting are listed too. **Cancel** works on both.

## Import from the Saved Messages <Badge type="tip" text="1.10+" /> {#import}

An [import from your Saved Messages](./uploading#saved-messages) is one row, with one file or with a hundred: how many files are done, how many MB, and the time left. **Pause** and **Cancel** apply to the whole import.

<img class="shot" src="/images/transfers-import.png" alt="Transfers: an import from the Saved Messages in one row, with Pause and Cancel">

## Left out <Badge type="tip" text="1.4+" /> {#left-out}

After a [realignment](./recovery#two-pcs-at-the-same-time), a **Left out** row lists the changes made on this PC that did not make it into the archive. Click it to reopen **Two PCs wrote at the same time** and put back the ones you want. The row stays for a week.

<img class="shot" src="/images/transfers-left-out.png" alt="Transfers with the Left out row">

## Recent

The latest completed changes and downloads, with their time. When nothing is pending, the page says that everything is confirmed in the channel.

## After a restart

The queue is saved on your PC. After closing GramVault or restarting the PC, pending changes resume by themselves; there is nothing to do.
