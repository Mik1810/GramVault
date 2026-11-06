# GramVault working conventions

- Develop on the persistent `dev` branch. Promote tested blocks through a `dev` → `main` PR using a merge commit. Keep both branches; avoid a new permanent branch for every issue.
- Prefer Bash in Ubuntu WSL for repository operations, Python and Rust. Use PowerShell for Windows-specific operations. A Windows host may still launch WSL through its configured shell.
- Read only the relevant repository skill when its task applies:
  - `.agents/skills/gramvault-wsl-dev/SKILL.md`: development and validation.
  - `.agents/skills/gramvault-wait/SKILL.md`: running builds, CI and authenticated guest tests.
  - `.agents/skills/gramvault-promote/SKILL.md`: promotion, issue completion and branch cleanup.
- Run focused checks during changes and `bash scripts/check-dev.sh` at the completed code boundary. Follow `docs/DEVELOPMENT_WORKFLOW.md` for CI and promotion evidence.
- Reuse the verified pinned TDLib bundle. Avoid native rebuilds and repeated checks without a concrete reason.
- Preserve unrelated changes, existing authorization, private credentials and personal test receipts. Repository skills do not authorize additional Telegram sends, deletions or configuration changes.
- Update `docs/PROJECT_STATUS.md` when behavior or completion status changes. Original issue specifications under `docs/issues` are historical snapshots; live issue bodies carry progress.
