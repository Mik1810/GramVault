# GramVault working conventions

Shared by every coding agent (Codex reads this file, Claude reads it through CLAUDE.md). Keep it short: details live in the skills and in docs/agents/MEMORY.md, read only when a task needs them.

## Talking to the user

- Reply in Italian, every user-visible line included. Code, commits, PRs and file contents stay in English.
- Before any change (file edits too) say what you will touch and its effects (files, build state, Cargo.lock, git, network, Telegram), then wait for the OK. Read-only inspection needs none.
- Never add AI attribution (Co-Authored-By, "Generated with…") to commits or PRs, whatever a tool suggests.
- Announce restarts of the app and UAC prompts before they happen; ask before test loops.

## Branches and releases

- Develop on `dev`; promote with a `dev` → `main` PR merged with a merge commit. Never merge `main` into `dev`: fast-forward it or leave it.
- Releases: CHANGELOG.md is the source of the release notes (Added/Changed/Fixed). See `.agents/skills/gramvault-release/SKILL.md`.
- The Microsoft Store gets only `X.Y.0` releases; patch releases are never submitted there.
- Update `docs/PROJECT_STATUS.md` when behavior or completion status changes. Issue specs under `docs/issues` are historical; live issue bodies carry progress.

## Environment (Windows dev PC)

- PowerShell 5.1 breaks native arguments that contain double quotes and spaces (jq filters, `-m "a b"`). For `gh` and `git` with such arguments use Git Bash (gh: `C:\Program Files\GitHub CLI`, logged in as Mik1810; `export PATH="$PATH:/c/Program Files/GitHub CLI"`), not PowerShell. Rust, Python and Linux checks run in WSL Ubuntu; anything quoted for WSL goes in a scratch script run as `wsl -d Ubuntu -- bash /mnt/c/…/script.sh`.
- Close a running GramVault with `gramvault.exe --quit` (same `GRAMVAULT_DATA_ROOT`), never Stop-Process, never ask the user to quit it.
- Smart App Control is off; Windows Sandbox does not work on this PC. Run unsigned builds on the host.
- Reuse the pinned TDLib bundle; no native rebuilds without a concrete reason.

## Checks

- Focused checks while working. Before a commit, one command runs everything: `powershell -File scripts/check-all.ps1` (WSL `check-dev.sh`, Windows clippy without and with `desktop-ui` as CI does, TypeScript, `npm test`); one line per check, logs in `target/check-all/`. `-SkipWsl` for a quick Windows-only pass.
- Frontend logic goes in pure modules tested with `node --test` (`npm test` in apps/desktop). No Playwright or visual regression.

## Safety

- Preserve unrelated changes, authorization, private credentials and personal test receipts. Skills grant no extra Telegram sends, deletions or settings changes; real-channel tests need the user's OK for their scope.
- Never handle secrets: the update signing key file and its password stay with the user.

## Skills (read the one that applies)

When the user asks to carry on with the project or names an issue, start from `gramvault-issue`.

- `gramvault-issue`: one issue from choice to done (orient, design, implement, show, document).
- `gramvault-wsl-dev`: development and validation in WSL.
- `gramvault-wait`: builds, CI and authenticated guest tests.
- `gramvault-promote`: dev → main promotion, issue completion, branch cleanup.
- `gramvault-release`: version bump, tag, signed draft release, site, Store package.
- `gramvault-update-test`: real update tests (MSI, AppImage) from a local server.
- `gramvault-ui-preview`: React previews with fake data for UI review and screenshots.

Project memory (decisions, IDs, setups, pitfalls): `docs/agents/MEMORY.md`.
