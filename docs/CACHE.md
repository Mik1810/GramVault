# Download, cache e apertura esterna — GV-16 / #17

Codice: `crates/app/src/cache.rs`, `crates/app/src/transfers/download.rs`, `crates/catalog/src/content.rs`, `crates/platform/src/open.rs`.

## Risoluzione

`DownloadService::fetch_node` parte dal nodo e risolve la versione corrente, il blob e le sue copie fisiche nel canale del vault, tramite `CatalogHandle::node_content`. Le copie vengono provate in quest'ordine: `available`, poi `unknown`. Quelle `missing` o `inaccessible` vengono saltate. Una copia in un'altra chat non viene mai proposta.

L'adattatore TDLib (`TdDocuments`) rilegge ogni volta il messaggio per ottenere un riferimento al file aggiornato, invece di fidarsi di un `file_id` salvato. Lascia scaricare TDLib nella propria cartella e copia quei byte in un file nuovo ed esclusivo nella cartella `partial/` della cache. Il percorso di TDLib è solo una sorgente temporanea.

## Verifica e pubblicazione

- Un download diventa una copia dell'app solo dopo il controllo di dimensione e SHA-256 rispetto al catalogo. Se non corrisponde, il file va in `quarantine/`, non diventa mai un risultato della cache e non viene aperto. Vale anche per un download interrotto che il trasporto ha riportato come riuscito.
- I byte verificati vengono pubblicati come `blobs/<blob_id>`, dopo flush e rename, e registrati in `cache_entries` con stato `verified`. Il nome originale non è mai un percorso della cache.
- Ogni lettura dalla cache ricalcola l'hash prima di restituire il file. Una voce corrotta va in quarantena, viene marcata `missing` e il file viene riscaricato. Senza rete l'operazione fallisce senza aprire nulla.
- Le richieste dello stesso blob sono serializzate. Quando la prima scrive il risultato in cache, la seconda lo trova già disponibile.

### Download multipart diretto

Per «Scarica», un nuovo lavoro multipart senza una copia verificata in cache scrive le parti verificate in `.gramvault-<job-id>.part` nella cartella scelta. SQLite registra ogni parte dopo il flush. Alla ripresa, GramVault tronca le scritture che superano l'ultimo confine confermato. Se la cartella è temporaneamente indisponibile, il lavoro resta in coda e viene ritentato.

GramVault verifica dimensione e SHA-256 dell'intero file prima di pubblicarlo nella stessa cartella, senza sovrascrivere. Se nel frattempo il nome è stato occupato, la coda può pubblicare la stessa ricostruzione con un nome numerato. Nella destinazione serve spazio per una sola copia completa. La parte in lavorazione e gli eventuali dati temporanei di TDLib occupano spazio nelle rispettive cache. La ricostruzione nella destinazione è in chiaro, anche con un archivio cifrato.
- La disponibilità delle copie remote viene aggiornata solo con esiti definitivi. Un download riuscito segna la copia `available`, un messaggio assente `missing`, un accesso negato `inaccessible`. Gli errori transitori non cambiano lo stato.
- **File a parti** (#87): GramVault scarica una parte alla volta, ne verifica dimensione e SHA-256 e la accoda al file temporaneo. Per «Scarica» la coda conserva la parte accodata su disco e aggiorna SQLite dopo la sincronizzazione. Se GramVault si chiude, alla riapertura dello stesso archivio taglia gli eventuali byte scritti dopo l'ultimo avanzamento registrato e riprende dalla prima parte restante. Una parte mancante, rifiutata o corrotta interrompe il download. Prima di pubblicare il file ricomposto, GramVault verifica dimensione e SHA-256 dell'intero file. Il temporaneo può occupare la dimensione intera del file più una parte. «Apri» ed Esplora file usano la ricomposizione già esistente.

## Apertura ed export

- **Coda di «Scarica».** Il catalogo locale conserva i lavori in ordine, con la versione e la cartella di destinazione scelte al momento della richiesta. «Trasferimenti» legge i lavori attivi e i 30 esiti più recenti dallo stesso catalogo. Il driver riprende la coda quando l'archivio è aperto e la connessione è pronta. Se il file era già stato pubblicato prima di un arresto, il driver ne verifica i byte nel percorso previsto prima di considerare concluso il lavoro o scegliere un altro nome.

- **Apertura** (dal 1 dicembre 2026, decisione dell'utente): «Apri» salva il file nella stessa cartella di «Scarica» e lo apre da lì con l'associazione di sistema. Così fuori dall'app ne esiste una sola copia. Su Windows usa `ShellExecuteW` con il percorso come argomento strutturato, altrove `xdg-open` o `open` con argv separati. Nessuna command line viene costruita da un nome remoto.
- **Copie già scritte** (`vault/copies.rs`, `config/local-copies.json`): «Apri» riusa subito la copia della stessa versione quando dimensione e date coincidono con quelle registrate. Se i metadati cambiano, e ogni volta con «Scarica», GramVault verifica dimensione e SHA-256 in sottofondo. Un cambiamento dei byte che lascia identici i metadati può sfuggire al controllo veloce di «Apri». Se la verifica fallisce, GramVault scrive la versione corretta dalla cache o da Telegram e, se il nome è occupato, salva una copia numerata accanto al file dell'utente.
- **`open-copies/`**: eliminata, nel codice e su disco. All'apertura dell'archivio la cartella lasciata dalle versioni precedenti viene cancellata; una copia ancora aperta in un'applicazione resta fino all'apertura successiva.
- **Export**: `export_node` scrive in un temporaneo esclusivo nella cartella di destinazione, ricontrolla l'hash, fa flush e poi rinomina secondo la politica scelta. `Skip` non tocca un file esistente. `Rename` sceglie `nome (n).ext`. `Replace` sostituisce in modo atomico. Se la sostituzione fallisce, per esempio con un file bloccato o una cartella con lo stesso nome, la destinazione resta intatta e il temporaneo viene rimosso.
- **Copie numerate con nomi lunghi**: «Scarica» e «Apri» accorciano il nome su disco quando serve spazio per ` (n)` entro 255 byte. Conservano l'estensione quando entra. Il registro delle copie ricorda il nome del catalogo per riconoscere una copia accorciata alla richiesta successiva.
- I nomi non validi su Windows, cioè dispositivi riservati, caratteri vietati e punto o spazio finale, vengono rifiutati da `ExportPath`.

## Lease, LRU e riparazione

- Un `Lease` impedisce l'evizione di un blob mentre un export o una copia lo legge. Le voci con `pinned` non vengono mai rimosse.
- L'evizione LRU è misurata in byte: rimuove le voci verificate meno recenti, senza pin né lease, finché la cache rientra nel budget. Gli accessi vengono scritti a gruppi (`flush_access`) e un accesso più vecchio non fa arretrare una voce.
- `reconcile` ripara dopo un crash: conserva la ricomposizione del download ancora in corso e rimuove gli altri file parziali, le voci senza file o lasciate a metà (`partial`, `evicting`, `missing`) e i file in `blobs/` che non hanno una voce.
- `usage` riporta i byte di blob, file parziali e quarantena.

## Cache di TDLib

Dal 29 novembre la copia di TDLib viene cancellata (`deleteFile`) appena non serve più. Succede dopo la verifica dell'impronta di un caricamento e dopo la copia di un download nella cache verificata o, dal 5 dicembre, nella copia per Esplora file, e solo se la copia sta nella cartella di TDLib, mai la copia di staging o un file dell'utente. In più, il driver applica ogni 10 minuti di inattività il limite di 256 MiB (`TDLIB_CACHE_TARGET`). Nelle Impostazioni, «Spazio su disco» mostra le due cache, e «Libera spazio» porta a zero la cache di TDLib, sempre risparmiando i file usati nell'ultima ora. La rilettura di un file aspetta ora fino a 120 secondi senza nuovi byte, non 120 secondi in tutto. Allo stesso modo, il completamento degli invii si ferma solo dopo 15 minuti senza avanzamento: un file grande su una linea lenta non viene più interrotto a metà.


I file scaricati da TDLib sono sorgenti temporanee. `TdDocuments::limit_tdlib_cache` limita la cache di TDLib con `optimizeStorage`, usando i parametri dello schema fissato (`size` impostato, gli altri limiti ai valori predefiniti di TDLib). Non agisce, e risponde `Deferred`, mentre ci sono trasferimenti attivi o invii pendenti nell'adattatore. In più, TDLib non cancella i file creati nell'ultima ora (`TD_CACHE_IMMUNITY_SECONDS`), così un download in corso resta protetto. `tdlib_cache_bytes` riporta la dimensione dei file di TDLib per la vista dell'uso del disco, accanto a `BlobCache::usage`. La dimensione si legge solo da una risposta `storageStatistics` esplicita.

## Da fare

- Provare il limite della cache di TDLib con la sessione reale.
- Collegare la corsia Download dello scheduler e le azioni della GUI (#24). Oggi `DownloadService` si usa su richiesta.
- Fare una prova sul canale reale con l'adattatore TDLib.
