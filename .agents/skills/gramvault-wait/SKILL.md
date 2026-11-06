---
name: gramvault-wait
description: Track GramVault CI jobs, builds and headless Telegram test processes without repeated restarts or excessive polling. Use when an existing operation is running or needs local user input.
---

# Wait for a known operation

Record the exact operation identity before waiting: workflow run ID and head SHA, tool cell ID, or process session ID plus guest ID. Observe that operation until authoritative output says completed, failed or missing. A read timeout is not process termination.

For local builds, poll the existing process handle. For GitHub, fetch compact run/job summaries via the connector; fetch logs once a failing or unexpectedly slow step needs diagnosis. Running-job logs can be unavailable without the job having failed.

Default to one interruptible 30–60 second wait between CI checks. For a stable long native compilation, reduce the frequency further using bounded interruptible waits. Keep the user informed as required by the session, but avoid repeated messages containing only an unchanged status. Use available time for independent useful work.

Never create a new workflow run, guest or build merely because observation timed out. Re-run only after a verified failure and an identified reason; target the failed job when supported. Inspect cache hit/miss and the active step before treating a native build as stuck. Distinguish queue time from execution time.

Require real completion evidence: the expected run/head and successful jobs; or the guest process ExitCode and expected result. A host wsb wrapper exit code alone does not prove guest success. A completed upload file does not prove a sent Telegram message; use the durable final-message receipt.

When local authentication needs a person, give one concise instruction pointing to the existing private input page/folder. Never ask for phone, codes or passwords in chat, read their pending request file, or submit guessed values. Avoid cycles of status-only turns while the same human action is outstanding. Preserve the live handle and follow the host's goal/blocking rules when applicable.

For authorized personal tests, retain the same profile/guest through the sequence. Perform the agreed cleanup and explicit logout at the end; do not destroy a possibly active session to simplify waiting. Keep personal receipts and traces under ignored local storage.
