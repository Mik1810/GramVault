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

Downloads in progress and waiting are listed too; a waiting download can be removed from the queue.

## Recent

The latest completed changes and downloads, with their time. When nothing is pending, the page says that everything is confirmed in the channel.

## After a restart

The queue is saved on your PC. After closing GramVault or restarting the PC, pending changes resume by themselves; there is nothing to do.
