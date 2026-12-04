---
name: gramvault-promote
description: Verify and promote tested GramVault work from the persistent dev branch to main, reconcile issue evidence and remove fully integrated temporary branches. Use for repository consolidation or an authorized release of a development block.
---

# Promote dev to main

Use two persistent branches: dev for implementation and main for validated work. Do not create a permanent branch per issue. Follow [the development workflow](../../../docs/DEVELOPMENT_WORKFLOW.md). Existing user authorization determines whether to merge now or prepare the PR for review; this skill grants no additional external permissions.

Fetch current remote refs, inspect local changes and compare actual commits. A network graph contains historical branch lanes and can be stale; inspect `git ls-remote --heads origin` and ancestry instead of inferring live branches or missing code from the picture.

Before promotion, include current main in dev when needed, resolve conflicts preserving independent work, and validate the final head. Run `bash scripts/check-dev.sh`. Verify the exact dev head's GitHub push workflows: CI on Linux and Windows, and TDLib when relevant. The PR into main also runs Packages (MSI, .deb, AppImage and Flatpak); it must pass before the merge. For documentation-only changes, report which checks are applicable rather than manufacturing build requirements.

Open or update one PR from dev to main. Describe final behavior, evidence and remaining limitations. Merge with the expected-head guard and merge method, so concurrent commits invalidate the attempt and ancestry remains usable. Do not squash the persistent development branch. Do not force an updated head through old checks.

After merging, verify main's resulting workflows and commits. Fast-forward dev to the resulting main only if no new development has arrived; otherwise preserve it and integrate normally. Keep both main and dev.

Close an issue only when its own requirements are evidenced; update its Markdown body and representative status label. Merging authentication code does not complete bootstrap-byte scanning or scheduler integration that does not exist yet. Preserve those outstanding requirements explicitly.

Before deleting temporary branches, confirm their changes are included. For non-ancestor merge-only tips, inspect merge equivalence and unique commits rather than using force deletion. Snapshot unrelated dirty work and preserve private files/worktrees. Never delete dev, main, unmerged work, or remote branches solely to simplify the graph.
