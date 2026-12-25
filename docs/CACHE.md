# Download e apertura esterna — GV-16 / #17

Codice: `crates/app/src/cache.rs` (cartella di lavoro e pubblicazione), `crates/app/src/transfers/download.rs`, `crates/catalog/src/content.rs`, `crates/platform/src/open.rs`.

**Dall'11 dicembre 2026 GramVault non tiene copie proprie dei file scaricati** (decisione dell'utente). Ogni download viene ricomposto nella cartella scelta e prende il suo nome solo dopo il controllo di dimensione e SHA-256. Prima esisteva una cache di file verificati da 1 GiB, con LRU, lease e quarantena: la cache sforava il limite con un file più grande, e la copia in Download già bastava a riaprire un file. Lo schema 18 elimina la tabella `cache_entries`; all'apertura dell'archivio le cartelle `blobs/` e `quarantine/` lasciate dalle versioni precedenti vengono cancellate.

## Risoluzione

`DownloadService` parte dal nodo e risolve la versione corrente, il blob e le sue copie fisiche nel canale del vault, tramite `CatalogHandle::node_content`. Le copie vengono provate in quest'ordine: `available`, poi `unknown`. Quelle `missing` o `inaccessible` vengono saltate. Una copia in un'altra chat non viene mai proposta.

L'adattatore TDLib (`TdDocuments`) rilegge ogni volta il messaggio per ottenere un riferimento al file aggiornato, invece di fidarsi di un `file_id` salvato. Lascia scaricare TDLib nella propria cartella e copia quei byte in un file nuovo ed esclusivo nella cartella di lavoro `partial/` del vault. Il percorso di TDLib è solo una sorgente temporanea.

## Ricomposizione nella destinazione

- **Cartella di lavoro.** `partial/` contiene solo il documento appena copiato da TDLib, cifrato se l'archivio è cifrato, finché i suoi byte non vengono accodati nella destinazione; subito dopo viene cancellato. All'apertura dell'archivio la cartella viene svuotata. Durante un download lo spazio usato è quindi: la copia di TDLib, un documento in `partial/` e il file in ricomposizione nella destinazione.
- **File in un solo documento.** Il documento viene controllato (dimensione e, se cifrato, SHA-256 del cifrato), decifrato se serve e scritto in `.gramvault-<blob>.part` nella cartella scelta, calcolando lo SHA-256 dei byte in chiaro. Se i byte non corrispondono si prova la copia successiva.
- **File a parti** (#87). GramVault scarica una parte alla volta, ne verifica dimensione e SHA-256 e la accoda al file in ricomposizione. Le parti accodate restano tra una chiamata e l'altra: mentre TDLib scarica una parte, o senza connessione, la chiamata successiva riprende da lì, dopo aver tagliato i byte oltre l'ultima parte intera. Una parte mancante, rifiutata o corrotta interrompe il download e il file in ricomposizione viene cancellato.
- **Pubblicazione** (`cache::place`). Prima di dare il nome, GramVault rilegge tutto il file e ne verifica dimensione e SHA-256. Se non corrisponde il file viene cancellato e niente prende il nome. Poi applica la politica scelta: `Skip` non tocca un file esistente, `Rename` sceglie `nome (n).ext`, `Replace` sostituisce in modo atomico. Se la sostituzione fallisce, per esempio con un file bloccato o una cartella con lo stesso nome, la destinazione resta intatta e il temporaneo viene rimosso.
- Due download dello stesso contenuto sono serializzati, così non scrivono mai insieme lo stesso file in ricomposizione. Ognuno scarica i propri byte: non esiste una copia condivisa.
- La disponibilità delle copie remote viene aggiornata solo con esiti definitivi. Un download riuscito segna la copia `available`, un messaggio assente `missing`, un accesso negato `inaccessible`. Gli errori transitori non cambiano lo stato.
- La ricomposizione nella destinazione è in chiaro, anche con un archivio cifrato.

### Coda di «Scarica»

Il catalogo locale conserva i lavori in ordine, con la versione e la cartella di destinazione scelte al momento della richiesta. Ogni lavoro si ricompone in `.gramvault-<job-id>.part` nella cartella scelta; per un file a parti SQLite registra ogni parte dopo il flush, e alla ripresa GramVault tronca le scritture oltre l'ultimo confine confermato. Se la cartella è temporaneamente indisponibile, il lavoro resta in coda e viene ritentato. Se nel frattempo il nome è stato occupato, il file ricomposto resta e la coda lo pubblica con un nome numerato. «Trasferimenti» legge i lavori attivi e i 30 esiti più recenti dallo stesso catalogo. Il driver riprende la coda quando l'archivio è aperto e la connessione è pronta. Se il file era già stato pubblicato prima di un arresto, il driver ne verifica i byte nel percorso previsto prima di considerare concluso il lavoro o scegliere un altro nome.

## Apertura ed export

- **Apertura** (dal 1 dicembre 2026, decisione dell'utente): «Apri» salva il file nella stessa cartella di «Scarica» e lo apre da lì con l'associazione di sistema. Così fuori dall'app ne esiste una sola copia. Su Windows usa `ShellExecuteW` con il percorso come argomento strutturato, altrove `xdg-open` o `open` con argv separati. Nessuna command line viene costruita da un nome remoto.
- **Copie già scritte** (`vault/copies.rs`, `config/local-copies.json`): GramVault riusa la copia della stessa versione, anche senza connessione, dopo averne verificato dimensione e SHA-256 in sottofondo: sempre con «Scarica», e con «Apri» per i file fino a 1 GB (dall'11 dicembre 2026, BUG-01). Sopra 1 GB «Apri» riusa subito la copia quando dimensione e date coincidono con quelle registrate e la verifica solo se cambiano, per non rileggere file enormi a ogni apertura: un cambiamento dei byte che lascia identici i metadati può sfuggire solo lì (`QUICK_OPEN_ABOVE` in `vault/transfer.rs`). Se la verifica fallisce, GramVault scarica di nuovo la versione corretta e, se il nome è occupato, salva una copia numerata accanto al file dell'utente. Senza connessione si apre solo un file la cui copia è ancora intatta.
- **`open-copies/`**: eliminata, nel codice e su disco. All'apertura dell'archivio la cartella lasciata dalle versioni precedenti viene cancellata; una copia ancora aperta in un'applicazione resta fino all'apertura successiva.
- **Export di cartelle**: ogni file passa dalla stessa ricomposizione, con la politica `Skip`.
- **Copie numerate con nomi lunghi**: «Scarica» e «Apri» accorciano il nome su disco quando serve spazio per ` (n)` entro 255 byte. Conservano l'estensione quando entra. Il registro delle copie ricorda il nome del catalogo per riconoscere una copia accorciata alla richiesta successiva.
- I nomi non validi su Windows, cioè dispositivi riservati, caratteri vietati e punto o spazio finale, vengono rifiutati da `ExportPath`. Una destinazione che è un collegamento o una giunzione viene rifiutata.

## Cache di TDLib

Dal 29 novembre la copia di TDLib viene cancellata (`deleteFile`) appena non serve più. Succede dopo la verifica dell'impronta di un caricamento e dopo la copia di un download nella cartella di lavoro, e solo se la copia sta nella cartella di TDLib, mai la copia di staging o un file dell'utente. In più, il driver applica ogni 10 minuti di inattività il limite di 256 MiB (`TDLIB_CACHE_TARGET`). Nelle Impostazioni, «Spazio su disco» mostra le copie temporanee di Telegram, e «Libera spazio» le porta a zero, sempre risparmiando i file usati nell'ultima ora. La rilettura di un file aspetta fino a 120 secondi senza nuovi byte, non 120 secondi in tutto. Allo stesso modo, il completamento degli invii si ferma solo dopo 15 minuti senza avanzamento: un file grande su una linea lenta non viene più interrotto a metà.

**File aperti nel player (#117).** Prima che il player legga il primo byte, `config/watched.json` dell'archivio annota i documenti aperti ([watched.rs](../crates/app/src/vault/watched.rs)); alla chiusura la copia si cancella e la nota sparisce. Dopo un blocco o uno spegnimento la nota resta: con l'archivio aperto, la connessione pronta, nessun player e niente in coda, GramVault cancella le copie di quei soli documenti, al massimo otto al minuto. Quelle che un altro percorso sta usando restano annotate e si riguardano dopo: la nota sparisce solo quando la copia non c’è più.

I file scaricati da TDLib sono sorgenti temporanee. `TdDocuments::limit_tdlib_cache` limita la cache di TDLib con `optimizeStorage`, usando i parametri dello schema fissato (`size` impostato, gli altri limiti ai valori predefiniti di TDLib). Non agisce, e risponde `Deferred`, mentre ci sono trasferimenti attivi o invii pendenti nell'adattatore. In più, TDLib non cancella i file creati nell'ultima ora (`TD_CACHE_IMMUNITY_SECONDS`), così un download in corso resta protetto. `tdlib_cache_bytes` riporta la dimensione dei file di TDLib per la vista dell'uso del disco. La dimensione si legge solo da una risposta `storageStatistics` esplicita.

## Da fare

- Provare il limite della cache di TDLib con la sessione reale.
- Collegare la corsia Download dello scheduler e le azioni della GUI (#24). Oggi `DownloadService` si usa su richiesta.
- Fare una prova sul canale reale con l'adattatore TDLib.
