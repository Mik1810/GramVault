---
name: gramvault-release
description: Prepare and publish a GramVault release - version bump, CHANGELOG, dev to main PR, tag, signed draft release, site and Microsoft Store package. Use when the user asks for a release or a draft.
---

# Release GramVault

The user decides when; publishing the draft is theirs unless they say otherwise.

1. **Version** in five places, then let Cargo refresh the lock: `Cargo.toml` (`workspace.package.version`), `apps/desktop/tauri.conf.json`, `apps/desktop/package.json`, `apps/desktop/package-lock.json` (top `version` and `packages[""]`), `Cargo.lock` (run `bash scripts/dev-wsl.sh metadata --format-version 1 >/dev/null`). The release workflow fails if they differ.
2. **CHANGELOG.md**: move `[Unreleased]` items under `## [x.y.z] - date`, short Added/Changed/Fixed in English. The draft notes are pasted from it.
3. **docs/PROJECT_STATUS.md**: header date and version; a `## Versione x.y.z` section.
4. Checks: `bash scripts/check-dev.sh` (WSL), Windows clippy with and without `desktop-ui`, `npx tsc --noEmit` and `npm test` in apps/desktop.
5. Commit "Prepare GramVault x.y.z" on dev (no AI attribution), push, open the PR dev → main (body: Added / Changed / Evidence / Not verified). Wait for CI and Packages: `gh pr checks <n> --watch` from a WSL script.
6. Merge with the head guard and a merge commit: `gh pr merge <n> --merge --match-head-commit <dev sha>`. Tag the merge commit: `git tag -a vX.Y.Z <sha> -m "GramVault X.Y.Z"`, `git push origin refs/tags/vX.Y.Z`. Fast-forward dev (`git merge --ff-only origin/main`).
7. The Release workflow builds the packages, runs *Update signatures* (needs the `GRAMVAULT_UPDATE_KEYS*` secrets) and creates the draft with the packages and `latest.json`. If only signing fails, fix the cause and `gh run rerun <id> --failed`: packages are not rebuilt.
8. Check the draft: assets present; `latest.json` version and URLs point to `releases/download/vX.Y.Z/`; trusted comments say `version:X.Y.Z`.
9. After the user publishes: `releases/latest/download/latest.json` must answer with the new version; the Site workflow redeploys on `release: published` (the `github-pages` environment allows tags `v*.*.*`). If the site still shows the old version, `gh workflow run site.yml --ref main`.
10. Store: the `store-windows-x64-msix` artifact of the release run is kept 7 days; download it for Partner Center if a Store submission follows.
11. Update the affected issues (status sections, labels).
