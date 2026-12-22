---
name: gramvault-ui-preview
description: Show UI changes as React previews with fake data before touching the app, and take screenshots for README, site or Store. Use when the user wants to see or choose a UI design.
---

# UI previews

The user wants real React previews with a scene selector, not mockups or static images.

- Pages: `apps/desktop/<name>-preview.html` + `apps/desktop/frontend/<Name>Preview.tsx`, served by `npm run dev` in apps/desktop (port 1420; `.claude/launch.json` entry `desktop-frontend`). They stay untracked: list them in `.git/info/exclude`. Existing: setup, explorer, settings, updates, realign.
- Render the real components (CatalogExplorer, Advanced, Start, notices) with made-up entries and a fake `window.__TAURI_INTERNALS__ = { invoke, transformCallback }`; answer every command the components call (`store_install`, `app_version`, `update_supported`, …). Fake `fetch` for external APIs.
- Scenes: `?scene=<id>` with a `<select>` fixed at the bottom left; `&clean` hides it for screenshots; `?lang=en`. To show a new component in the real notice stack, render it there; drive multi-step flows by clicking from a small effect.
- Show the options side by side, wait for the user's choice, then implement in the real component and remove the mock.
- Screenshots: headless Edge `--headless=new --lang=en-US --window-size=1100,680 --screenshot=<file> <url>` (quote paths with spaces). README GIF: `node .local/tools/record-gif.mjs <folder> <seconds>` on `explorer-preview.html?play=manual`, then ffmpeg in WSL (concat, fps=30, tpad hold, palettegen/paletteuse).
- Texts: Italian and English in `frontend/i18n/locales`; the user reviews wording, prefers plain present tense ("chiede", not "chiederebbe").
