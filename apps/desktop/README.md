# Prototipo desktop GramVault

La demo Esplora file usa React e TypeScript con Vite. Si apre su `Archivio → Documenti → Università` con sei elementi di esempio. Sono disponibili navigazione dall'albero e dal percorso, ricerca per prefisso, ordinamento e dettagli del file. Le azioni sui file e le altre sezioni sono visualizzate come disabilitate.

## Anteprima in WSL

Dalla radice del repository, con Node.js 24:

```bash
cd apps/desktop
npm ci
npm run dev
```

Apri `http://127.0.0.1:1420` nel browser. `npm run build` verifica i tipi e produce la build frontend in `dist/`.

## Finestra nativa Windows

Da `apps/desktop` in un terminale Windows con Node.js 24, Rust, MSVC e WebView2:

```powershell
npm ci
npm run desktop:dev
```

`npm run desktop:build` produce `target/release/gramvault-desktop.exe` dalla radice del workspace. Il workflow **Desktop prototype** pubblica lo stesso eseguibile come artefatto di CI. La build usa la feature Cargo `desktop-ui`, separata dai controlli ordinari del workspace.

I dati sono fixture TypeScript. Il prototipo non apre il catalogo SQLite e non usa credenziali o connessioni Telegram. Il collegamento in sola lettura alle query del catalogo è il passo successivo.
