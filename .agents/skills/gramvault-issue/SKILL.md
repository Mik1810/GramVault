---
name: gramvault-issue
description: Move GramVault forward by taking one GitHub issue from choice to done - orient, explain, design, implement, show, document, update the issue. Use when the user says to carry on with the project or names an issue.
---

# Carry an issue through

Every step that changes something waits for the user's OK (AGENTS.md). Reply in Italian, plainly.

1. **Orient.** `git status`, last CI on dev, `gh issue list --state open` with labels, `docs/PROJECT_STATUS.md` ("In corso"). Propose the next issue with one reason; the user chooses.
2. **Understand.** Read the live issue body (`gh issue view <n>`), not the historical spec in `docs/issues`. Explain in plain words what it asks and what changes for the user; answer its open questions with a recommendation; ask only the decisions that are the user's.
3. **Design.** Visible parts: React previews first (`gramvault-ui-preview`), the user picks. Everything else: a short plan listing files and effects. For new dependencies, security or crypto, check current sources and say what you found.
4. **Implement.** Fragile logic in pure modules with tests (`node --test`, Rust unit tests). Focused checks while working; at the end `bash scripts/check-dev.sh` and the two Windows clippy runs.
5. **Show it.** When the change is visible or risky, a compiled build or a real test (`gramvault-update-test`, real-channel tests only within the agreed scope). Announce restarts and UAC prompts first; clean up afterwards.
6. **Close the loop.**
   - User-facing texts (README, `site/privacy.md`, guide, CHANGELOG `[Unreleased]`): draft, get approval, then write.
   - `docs/PROJECT_STATUS.md`; new decisions, IDs or pitfalls in `docs/agents/MEMORY.md`.
   - Commit on dev (no AI attribution) and push only when the user says so.
   - Issue: rewrite its "Stato (date)" section with checked items, commits and what is left; set the status label (`status: in progress`, close only when its requirements are evidenced).
7. **Next.** Propose a release (`gramvault-release`) when a user-visible block is done, otherwise the next issue.
