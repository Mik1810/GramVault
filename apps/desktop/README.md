# Prototipo desktop GramVault

Esplora file usa React e TypeScript con Vite. Su Windows legge i cataloghi SQLite già presenti e mostra cartelle, percorso, ricerca per prefisso nell'intero archivio e dettagli della versione corrente. La lista usa l'ordinamento del catalogo e pagine da 200 elementi. L'albero segue il percorso e le cartelle della pagina corrente.

La demo si apre su `Archivio → Documenti → Università` con sei elementi di esempio. Il browser usa direttamente la demo. In Tauri puoi sceglierla dalla schermata degli archivi. Nella demo e nei cataloghi aperti in sola lettura le azioni sono disabilitate. Si attivano con la sessione Telegram (vedi sotto).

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

`npm run desktop:build` produce `target/release/gramvault-desktop.exe` dalla radice del workspace. Il workflow **Packages** costruisce l'installer che lo contiene, come artefatto di CI. La build usa la feature Cargo `desktop-ui`, separata dai controlli ordinari del workspace.

## Telegram e vault

All'avvio l'app si connette a Telegram da sola. Se serve l'accesso, chiede un dato alla volta: telefono, codice, password in due passaggi. Se il profilo ha un canale salvato, lo riapre senza domande e porta direttamente in Esplora file. Altrimenti mostra l'elenco dei canali e basta sceglierne uno: il comando `start` del driver trova il vault dal bootstrap del canale, salva la scelta e apre il catalogo. Se su questo PC il catalogo non c'è ancora, chiede una conferma prima di ricostruirlo dal canale.

Gli strumenti di manutenzione sono in **Impostazioni**, nella barra laterale, ciascuno con una riga che spiega cosa fa: stato, completamento degli invii, checkpoint, verifica del ripristino e controllo del canale. Da lì si trovano anche cambio di canale e uscita da Telegram. Senza connessione, «Sfoglia i cataloghi senza connessione» apre i cataloghi locali in sola lettura. Sono gli stessi comandi della CLI (`gramvault_app::driver`), eseguiti da un solo ciclo su un thread dedicato. Una richiesta in più mentre GramVault lavora riceve subito «occupato» e la finestra non si blocca.

L'app cerca:

- `tdjson.dll` accanto all'eseguibile, oppure il percorso in `GRAMVAULT_TDJSON`;
- le credenziali API (`api_id`, `api_hash`) in `telegram-api.env` nella cartella dati, oppure nel file indicato da `GRAMVAULT_ENV_FILE`;
- la sessione salvata in `sessions/` nella cartella dati. Se ce n'è una sola la riusa senza nuovo accesso. Se non ce n'è nessuna ne crea una nuova. Con più sessioni scegli con `GRAMVAULT_PROFILE_ID`.

Quando il vault aperto nella sessione è lo stesso mostrato da Esplora file, i pulsanti della barra lavorano sul canale:

- **Importa** crea una cartella con il contenuto della cartella locale indicata, dentro la cartella corrente;
- **Nuova cartella** la crea nella cartella corrente;
- **Rinomina** e **Cestino** agiscono sul file selezionato. Il cestino chiede una seconda conferma;
- **Esporta** scarica l'intero vault in una cartella nuova e verifica ogni file;
- **Apri** (o doppio click sul file) scarica e verifica la versione corrente, poi apre una copia separata con l'app associata. Le modifiche a quella copia non cambiano il vault;
- un click seleziona file e cartelle; doppio click o Invio aprono la cartella o il file;
- **F2** rinomina e **Canc** sposta nel cestino l'elemento selezionato, fuori dai campi di testo. Il cestino di una cartella procede un elemento alla volta;
- trascinare un elemento su una cartella della lista, del percorso o dell'albero lo sposta lì. Cicli e collisioni di nome vengono rifiutati dal core. Durante una ricerca il trascinamento è disattivato. Su Windows il trascinamento HTML5 funziona solo con il drop nativo di Tauri disattivato (`dragDropEnabled: false` in `tauri.conf.json`), quindi per ora i file non si trascinano da Esplora risorse;
- **Cestino**, nella barra laterale, elenca gli elementi cestinati anche senza sessione. Con il vault aperto, **Ripristina** li rimette nella cartella e con il nome originali, e rifiuta una collisione di nome invece di sovrascrivere.

Senza connessione a Telegram compare un avviso e le modifiche sono disattivate: il driver rifiuta subito ogni comando che richiederebbe la rete, invece di metterlo in coda come se fosse fatto. Le modifiche locali non ancora confermate sul canale sono contate a parte, perché non fanno ancora parte del catalogo mostrato. Si completano con **Completa ora**, oppure le completa da solo il driver quando il vault è aperto e c'è connessione. Il primo tentativo automatico parte subito, poi passa almeno un minuto tra un tentativo e l'altro. Dopo ogni errore l'attesa raddoppia, fino a 15 minuti. Durante un completamento automatico i nuovi comandi aspettano in coda o ricevono «occupato». Anche il cestino o il ripristino di una cartella interrotto (finestra chiusa, crash) viene ripreso così: ogni elemento riprende l'operazione già registrata, senza doppioni. Un job in pausa per modifiche esterne invece aspetta te. Se la sessione perde i permessi o fa logout, il lavoro automatico si ferma fino al tentativo successivo.

La destinazione viene fissata quando invii il comando, quindi cambiare cartella dopo non la sposta. Le modifiche e i caricamenti vanno in coda: il comando risponde subito e il driver li conferma sul canale in sottofondo, un passo alla volta, gestendo gli altri comandi tra un passo e l'altro. Così un caricamento lungo non blocca la finestra. La vista si aggiorna man mano che Telegram conferma, e alla fine compare «Tutte le modifiche sono confermate sul canale». Senza sessione o con un altro vault, i pulsanti restano disabilitati come nella demo.

Quello che digiti per l'accesso arriva solo a TDLib: non compare nello stato, nei risultati o nei log. Chiudendo la finestra l'app chiude il vault e TDLib e conserva la sessione. Se un comando è ancora in corso dopo 15 secondi, la chiusura procede e il comando viene riconciliato al riavvio. **Esci da Telegram** chiede una seconda conferma, poi fa il logout ed elimina la chiave protetta.

## Cataloghi locali

Il programma cerca `accounts/<account>/vaults/<vault>/catalog/catalog.sqlite3` sotto la cartella dati locale di GramVault. Per una prova isolata o un percorso personalizzato, imposta `GRAMVAULT_DATA_ROOT` a una cartella assoluta prima dell'avvio. Se trova un solo catalogo, lo apre direttamente. Con più cataloghi mostra il selettore. La lettura non acquisisce il lock del writer e non esegue migrazioni. La UI funziona offline e mostra lo stato remoto registrato nel catalogo, senza contattare Telegram.
