---
name: gramvault-wsl-dev
description: Develop and validate GramVault Rust code using WSL and the pinned Windows cross-build workflow. Use for implementation, local tests and build troubleshooting in this repository.
---

# GramVault development in WSL

Use Bash in Ubuntu WSL for Git, rg, Python, Rust and log processing. When the host shell is PowerShell, invoke one `wsl -d Ubuntu -- bash ...` command and perform the actual work inside Bash. Put fragile multiline operations in a repository script instead of nesting shell quoting.

Use PowerShell for Windows-specific operations: Windows Sandbox control, DPAPI/ACL checks, SDK discovery and native Windows CI scripts. Changing shells does not make Linux tests prove Windows behavior.

Start from the current dev checkout and inspect its status once. Follow [the development workflow](../../../docs/DEVELOPMENT_WORKFLOW.md). Preserve unrelated changes and existing authorization.

Use the pinned toolchain through `bash scripts/dev-wsl.sh`. Keep its existing Cargo target/cache stable. During implementation run tests for the changed component. At a reviewable boundary run `bash scripts/check-dev.sh`; pass a package name for a focused check. Repeat passing checks only after a relevant change, failure or new concern.

Build Windows diagnostic executables with `scripts/build-windows-from-wsl.sh` and the existing MSVC/SDK libraries. This script produces Windows binaries but does not execute them. Use native Windows CI or the already established headless guest for Windows runtime evidence.

Reuse the verified TDLib bundle for its exact native pin, architecture and schema. A Rust-only edit does not require rebuilding TDLib. Do not change Build-TdLib.ps1 cosmetically, because it participates in the native cache key. If a cache is missing, inspect why before starting a long rebuild; never reuse an incompatible bundle to make a check pass.

This checkout currently lives on the Windows drive through /mnt/c. A Linux-filesystem checkout/cache can improve I/O, but moving the repository is a separate operation: preserve commits, private files and active worktrees. Do not silently create a divergent second working copy or claim that invoking WSL already migrated storage.

Batch independent reads/checks. Report a verified result, the remaining uncertainty and the next action; avoid recounting every command.
