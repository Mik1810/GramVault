# Archive invariants and recovery guarantees

For maintainers. What GramVault promises when something stops halfway, what it assumes, and which test backs each promise. The formats and procedures stay in their own documents; this page connects them ([#127](https://github.com/Mik1810/GramVault/issues/127)).

## 1. What lives where

| Where | What | If it is lost |
| --- | --- | --- |
| Telegram channel | Bootstrap, data documents, events, checkpoints, key document (encrypted archives) | This is the archive: see [assumptions](#3-assumptions) |
| Catalog (SQLite, this PC) | Folders, files and versions; the queue of operations; receipts of what was sent | The archive is rebuilt from the channel; **queued and unconfirmed operations are lost** |
| Staging folder (this PC) | Temporary copies of what is being sent | Made again from the source file, if it is still there and unchanged |
| Protected key (this PC, encrypted archives) | Archive key, so the password is not asked again | Unlock with the password or the recovery key |

Two rules hold everything together:

1. **The intention is saved before it is accepted.** The catalog commits an operation before the app reports it as queued.
2. **A change is part of the archive when its event is confirmed on the channel.** This PC shows it after one SQLite transaction applies it. A crash between the two is repaired by applying that same event, never by making a new one.

Data documents on the channel with no applied event are not files of the archive. They are orphans: reported, never deleted by the check.

## 2. One upload in parts, from staging to replay

A file over 2,000 MiB goes as parts of 1,900 MiB, at most 999. The same steps apply to a smaller file with a single document. Details: [OPERATIONS](OPERATIONS.md#file-a-parti-87-migrazione-0013), [PROTOCOL_V1](PROTOCOL_V1.md#7-producer-outbox-e-punto-di-commit).

```mermaid
sequenceDiagram
    participant A as App
    participant C as Catalog
    participant S as Staging
    participant T as Telegram channel
    A->>C: save the operation
    C-->>A: accepted
    A->>C: hashes of the file and of every part
    loop each part, in order
        A->>S: copy one part and check its hash
        A->>C: record that the send begins
        A->>T: send the part document
        T-->>A: final message
        A->>C: store the part receipt
        A->>S: remove the copy
    end
    A->>C: freeze the event (next seq, exact bytes)
    A->>T: send the event document
    T-->>A: final message
    A->>C: apply the event in one transaction
    Note over T,C: The event on the channel is the commit point
    T-->>C: another PC reads the history and applies the same event
```

What a restart does, by the state found in the catalog:

```mermaid
flowchart TD
    R[Restart] --> Q{What was saved?}
    Q -->|operation only| P["Read the source again and hash it"]
    Q -->|parts confirmed, none in flight| N["Continue from the first part not confirmed"]
    Q -->|a part in flight| F{"Found on the channel?"}
    F -->|yes| OK["Store the receipt and go on"]
    F -->|no| U["Stays unknown: never sent again on its own"]
    Q -->|event frozen, not applied| E{"Found on the channel?"}
    E -->|yes| AP["Apply it"]
    E -->|no| W{"Surely absent for two minutes?"}
    W -->|yes| RS["Send the same bytes again"]
    W -->|no| K["Stays pending: no other change is committed"]
    Q -->|complete| D["Nothing to do"]
```

| Step | Durable state | If interrupted here |
| --- | --- | --- |
| Operation accepted | `queued` operation | Stays in the queue |
| Parts hashed (one read, no copy) | size and SHA-256 of the file and of each part | Hashed again from the source |
| Part copied to staging | the copy | Copied again. A source that changed fails the operation before the changed part is sent |
| Part sent | `sending`, temporary message id | Looked for on the channel. TDLib may still finish the send after the restart |
| Part confirmed | message id of the part | Never sent again |
| Event frozen | `seq`, hash and exact bytes in the outbox | The same bytes are used for every retry, and sent again if they never reached the channel |
| Event confirmed, not applied | outbox entry | The same event is applied later |
| Event applied | catalog, head | **Complete** |

**What "confirmed" checks.** A receipt must match the channel, the caption and the size. A data document whose confirmation arrives while GramVault still waits for it (it waits only for documents up to 1 MiB) is accepted on Telegram's word. Any other is found on the channel, downloaded again and compared by SHA-256, except a document that Telegram copied from the user's Saved Messages, whose bytes were hashed before the copy.

A search for a document in flight reads at most the newest 1,000 messages of the channel. Older than that, the operation stays unknown.

**An event that never left.** The catalog records `sending` before the event is handed to TDLib, so the process can end between the two. Such an event is sent again, with the same bytes, only when all of this holds:

- Telegram never answered with a message id for it (with one, TDLib sends it on its own);
- the catalog is writable and the event is still the next one after the head;
- the channel, read newest first back to an earlier event or to its start, has no message with its caption, not even one still being sent, and no other event with that number or a later one;
- it has been missing for two minutes while the archive is open.

Should the first one arrive after all, the channel holds two identical events, applied once. A data document in the same position is **not** sent again: it stays unknown, and the user can cancel it.

Checked by hand on 29 December 2026 with the real TDLib adapter, through the CLI on a test channel: the process was ended before the event left, the event and the one queued after it arrived after the two minutes, the channel gained exactly those two messages, and a trial restore gave the same tree.

## 3. Assumptions

### One writer

A lock of the operating system allows one writer per catalog on one PC. **Nothing locks the channel across PCs.** Moving to another PC asks the user to confirm that the old one is closed. If two PCs write anyway, the branch whose first change reached the channel first wins; the other PC turns read-only, realigns, and can make its left-out changes again ([FORK_RESOLUTION](FORK_RESOLUTION.md)). Real concurrent editing is not supported: [#116](https://github.com/Mik1810/GramVault/issues/116).

### Lost and deleted messages

| Gone from the channel | Effect |
| --- | --- |
| A data document | The file stays listed and is marked missing. Another copy of the same bytes is used if the channel has one |
| An event already covered by a checkpoint | None |
| An event after the latest usable checkpoint, with later events still there | A rebuild stops at the last coherent head, read-only |
| The newest event or events | A rebuild on a new PC ends at the head before them: nothing shows they were there |
| A checkpoint part or root | An older checkpoint is used, or the history from the bootstrap |
| The bootstrap | The channel is not accepted as an archive |
| Every key document (encrypted) | The password stops working on a new PC; the recovery key still opens the archive |

GramVault does not repair or delete anything on its own when it finds a loss.

### Retries

An error with a known outcome is retried after a delay, with the same content and, for events, the same bytes. An unknown outcome (timeout, lost answer, crash) is **not** retried: the document is looked for on the channel. The one exception is the event above, whose repetition is harmless. Telegram and SQLite share no transaction, so there is **no exactly-once promise**: the channel may hold a repeated or unused document. The reducer applies an identical event once; a repeated data document becomes a spare copy.

Cancelling an operation, or queuing a failed one again, can leave orphan documents.

### Checkpoints

A checkpoint is published parts first, root last, so an interrupted one is never used. A rebuild validates a whole candidate before writing anything and never mixes two. With no usable checkpoint it replays the history from the bootstrap, which needs every event still on the channel.

With **Delete superseded checkpoints** on (off by default) two complete checkpoints are kept, and nothing is deleted unless both are whole ([CHECKPOINT_RESTORE](CHECKPOINT_RESTORE.md#checkpoint-automatici)). A rebuild recovers metadata: it does not prove that every data document is still there.

## 4. Guarantees and their tests

The tests run against a simulated channel unless said otherwise. Paths are under `crates/`; `support/` means `app/tests/support/`.

| Guarantee | Test | Where |
| --- | --- | --- |
| A cut at any step of a single-document upload ends in the same catalog | `recovery_at_each_cut_matches_uninterrupted_catalog` | `app/tests/fake_remote.rs` |
| A crash after any document reaches the channel (parts, file, events) sends nothing twice | `uploads_survive_a_crash_after_every_document_sent` | `support/crash_flow.rs` |
| A file over the limit goes one part at a time, and a lost answer is not resent | `a_file_over_the_limit_goes_in_parts_one_at_a_time` | `support/upload_flow.rs` |
| A part still sending at a restart is awaited, not sent again | `a_part_still_sending_at_a_restart_is_awaited_not_sent_again` | `support/upload_flow.rs` |
| A source changed between parts stops the upload | `a_file_changed_between_parts_fails_before_the_changed_part_is_sent` | `support/upload_flow.rs` |
| An ambiguous event blocks later changes until the same bytes are confirmed | `ambiguous_send_blocks_other_intents_until_the_same_bytes_are_confirmed` | `app/src/committer/tests.rs` |
| An event that never left is sent after a restart, and the queue goes on | `an_event_that_never_left_is_sent_after_a_restart` | `app/tests/fake_remote.rs` |
| It is not sent before the wait, with its number taken, or when Telegram holds it | `a_missing_event_is_not_sent_again_before_the_wait`, `an_event_whose_number_is_taken_is_not_sent_again`, `an_event_telegram_holds_is_not_sent_again` | `app/tests/fake_remote.rs` |
| An event sent twice is applied once | `an_event_sent_twice_is_applied_once` | `app/tests/fake_remote.rs` |
| An event is called absent only past the one before it | `an_event_is_called_absent_only_past_the_one_before_it` | `app/src/transfers/tdlib.rs` |
| A receipt needs the right channel, caption and size | `receipt_requires_exact_chat_caption_and_final_size` | `app/src/transfers/tdlib.rs` |
| A second process cannot write; a killed one releases the lock | `a_second_process_cannot_write_and_a_killed_owner_releases_the_lock` | `apps/cli/tests/process_lock.rs` |
| Two PCs writing: the earlier branch stays, a rebuild follows it | `concurrent_devices_keep_the_earlier_branch_and_a_rebuild_follows_it` | `support/reconcile_flow.rs` |
| A fork stops the next part of an upload already started | `a_fork_blocks_the_next_part_of_an_existing_upload` | `support/reconcile_flow.rs` |
| A repeated data send becomes a spare copy | `a_repeated_data_send_becomes_a_spare_copy_of_the_same_blob` | `support/reconcile_flow.rs` |
| A deleted part is reported | `a_file_in_parts_survives_the_channel_check_and_a_deleted_part_is_reported` | `support/reconcile_flow.rs` |
| A file deleted while the app was closed is found missing | `a_file_deleted_while_closed_is_found_missing_and_others_are_not` | `support/checks_flow.rs` |
| A corrupt part is refused on download | `a_corrupt_part_is_refused_and_the_file_is_rebuilt_later` | `support/download_flow.rs` |
| A checkpoint interrupted anywhere leaves the previous one usable | `a_checkpoint_survives_a_crash_after_every_document_sent` | `support/crash_flow.rs` |
| Broken checkpoints are skipped and never mixed | `broken_candidates_fall_back_and_never_mix_into_the_restore` | `support/checkpoint_flow.rs` |
| A missing event after a checkpoint stops the rebuild at a coherent head | `a_gap_after_the_checkpoint_stops_at_the_coherent_head` | `support/checkpoint_flow.rs` |
| A checkpoint of the losing branch is refused | `a_checkpoint_on_the_losing_branch_is_refused` | `support/checkpoint_flow.rs` |
| Cleanup keeps two checkpoints, and deletes nothing if one is broken | `the_cleanup_keeps_two_checkpoints_and_deletes_only_the_older_ones`, `the_cleanup_deletes_nothing_when_a_kept_checkpoint_is_broken` | `support/checkpoint_flow.rs` |
| Encrypted whole and parted files survive lost receipts; altered bytes are refused | `encrypted_whole_and_parted_files_survive_lost_receipts_and_download` | `support/upload_flow.rs` |
| Encrypted checkpoint and later events restore; no key or a wrong key fails | `encrypted_checkpoint_and_later_event_restore_through_gv2_history` | `support/checkpoint_flow.rs` |
| Password and recovery key open the archive; wrong ones do not | `encrypted_archive_accepts_its_password_and_recovery_key` | `app/src/bootstrap/tests.rs` |

### Not verified by an automated test

- The whole unlock on a new PC, from the channel scan to the published catalog (checked by hand, below).
- Reading a data document back after its confirmation, with the real TDLib adapter, when the bytes on the channel differ.
- That documents over 1 MiB are never accepted without being read back.
- A document in flight that is older than the newest 1,000 messages.
- The effect of deleting every key document.
- Whether TDLib's history lists a message it has not sent yet.
- Sending a lost event again from the desktop app's own queue (checked by hand with the CLI only, below).
- A rebuild after the newest events were deleted.
- On a real channel: a data document altered, the network lost during a check, a power cut.

## 5. Example: an encrypted archive on a new PC

The old PC is lost or closed for good. You need the same Telegram account and the password or the recovery key.

1. Close GramVault on the old PC, if it still runs. What was queued there and not confirmed is not in the archive.
2. Install GramVault, sign in, choose **Open an archive you already have** and pick the archive's channel.
3. Enter the password, or choose the recovery key, and click **Open**: opening confirms that the other PCs are closed.
4. GramVault reads the channel, takes the newest valid checkpoint (or starts from the bootstrap), applies the later events in a temporary catalog and publishes it only when the replay is verified.
5. Files are downloaded when asked. Each is checked against its stored hash, decrypted, and checked against the hash of the plain file.
6. **Settings → Maintenance → Check the archive** says whether the data documents are still there.

Without the password, the recovery key and any PC that still holds the protected key, **the files cannot be recovered**. Without GramVault, the recovery key and `rage` still decrypt the documents ([guide](https://mik1810.github.io/GramVault/guide/encryption#decrypt-a-file-without-gramvault)).

Evidence: the two encrypted tests above, and a manual run on 8 December 2026 in an Ubuntu VM, where an archive created on Windows was opened with its password, rebuilt and a synthetic file downloaded with the expected content ([PROJECT_STATUS](PROJECT_STATUS.md)).
