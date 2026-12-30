---
name: gramvault-release
description: Prepare and publish a GramVault release - version bump, CHANGELOG, dev to main PR, tag, signed draft release, site and Microsoft Store package. Use when the user asks for a release or a draft.
---

# Release GramVault

The user decides when; publishing the draft is theirs unless they say otherwise.

1. **Version**: `wsl -d Ubuntu -- bash scripts/set-version.sh X.Y.Z` updates Cargo.toml, tauri.conf.json, package.json, package-lock.json and Cargo.lock together (the release workflow fails if they differ). Before tagging, run the **Update keys check** workflow (`gh workflow run update-keys-check.yml --ref main`): it proves the signing secrets open and match the public keys, signing nothing.
2. **CHANGELOG.md**: move `[Unreleased]` items under `## [x.y.z] - date`, short Added/Changed/Fixed in English. One entry, one line, never wrapped: GitHub shows every line break in the release notes. The draft notes are pasted from it.
3. **docs/PROJECT_STATUS.md**: header date and version; a `## Versione x.y.z` section.
4. Checks: `powershell -File scripts/check-all.ps1`.
5. Commit "Prepare GramVault x.y.z" on dev (no AI attribution), push, open the PR dev → main (body: Added / Changed / Evidence / Not verified). Wait for CI and Packages: `gh pr checks <n> --watch` from a WSL script.
6. Merge with the head guard and a merge commit: `gh pr merge <n> --merge --match-head-commit <dev sha>`. Tag the merge commit: `git tag -a vX.Y.Z <sha> -m "GramVault X.Y.Z"`, `git push origin refs/tags/vX.Y.Z`. Fast-forward dev (`git merge --ff-only origin/main`).
7. The Release workflow builds the packages, runs *Update signatures* (needs the `GRAMVAULT_UPDATE_KEYS*` secrets) and creates the draft with the packages and `latest.json`. If only signing fails, fix the cause and `gh run rerun <id> --failed`: packages are not rebuilt.
8. Check the draft: assets present; `latest.json` version and URLs point to `releases/download/vX.Y.Z/`; trusted comments say `version:X.Y.Z`.
9. After the user publishes: `releases/latest/download/latest.json` must answer with the new version; the release starts the Site workflow again on main, which fails if the Download page does not list the new version. If the site still shows the old one, `gh workflow run site.yml --ref main -f expected=vX.Y.Z`.
10. Store: only `X.Y.0` releases are submitted; skip this step for a patch. The `store-windows-x64-msix` artifact of the release run is kept 7 days; download it for Partner Center. The "What's new" also covers the patches released since the previous Store version.
11. Update the affected issues (status sections, labels).
