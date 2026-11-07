# Prototipo desktop GramVault

Esplora file usa React e TypeScript con Vite. Su Windows legge i cataloghi SQLite già presenti e mostra cartelle, percorso, ricerca per prefisso nell'intero archivio e dettagli della versione corrente. La lista usa l'ordinamento del catalogo e pagine da 200 elementi. L'albero segue il percorso e le cartelle della pagina corrente.

La demo si apre su `Archivio → Documenti → Università` con sei elementi di esempio. Il browser usa direttamente la demo. In Tauri puoi sceglierla dalla schermata degli archivi. Le azioni di trasferimento sono disabilitate in entrambe le modalità.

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

Il programma cerca `accounts/<account>/vaults/<vault>/catalog/catalog.sqlite3` sotto la cartella dati locale di GramVault. Per una prova isolata o un percorso personalizzato, imposta `GRAMVAULT_DATA_ROOT` a una cartella assoluta prima dell'avvio. Se trova un solo catalogo, lo apre direttamente. Con più cataloghi mostra il selettore. La lettura non acquisisce il lock del writer e non esegue migrazioni. La UI funziona offline e mostra lo stato remoto registrato nel catalogo, senza contattare Telegram.
