# Download, cache e apertura esterna — GV-16 / #17

Codice: `crates/app/src/cache.rs`, `crates/app/src/transfers/download.rs`, `crates/catalog/src/content.rs`, `crates/platform/src/open.rs`.

## Risoluzione

`DownloadService::fetch_node` parte dal nodo e risolve la versione corrente, il blob e le sue copie fisiche nel canale del vault, tramite `CatalogHandle::node_content`. Le copie vengono provate in quest'ordine: `available`, poi `unknown`. Quelle `missing` o `inaccessible` vengono saltate. Una copia in un'altra chat non viene mai proposta.

L'adattatore TDLib (`TdDocuments`) rilegge ogni volta il messaggio per ottenere un riferimento al file aggiornato, invece di fidarsi di un `file_id` salvato. Lascia scaricare TDLib nella propria cartella e copia quei byte in un file nuovo ed esclusivo nella cartella `partial/` della cache. Il percorso di TDLib è solo una sorgente temporanea.

## Verifica e pubblicazione

- Un download diventa una copia dell'app solo dopo il controllo di dimensione e SHA-256 rispetto al catalogo. Se non corrisponde, il file va in `quarantine/`, non diventa mai un risultato della cache e non viene aperto. Vale anche per un download interrotto che il trasporto ha riportato come riuscito.
- I byte verificati vengono pubblicati come `blobs/<blob_id>`, dopo flush e rename, e registrati in `cache_entries` con stato `verified`. Il nome originale non è mai un percorso della cache.
- Ogni lettura dalla cache ricalcola l'hash prima di restituire il file. Una voce corrotta va in quarantena, viene marcata `missing` e il file viene riscaricato. Senza rete l'operazione fallisce senza aprire nulla.
- Due richieste dello stesso blob condividono un solo download, grazie a una sezione esclusiva per blob: la seconda trova il risultato già in cache.
- La disponibilità delle copie remote viene aggiornata solo con esiti definitivi. Un download riuscito segna la copia `available`, un messaggio assente `missing`, un accesso negato `inaccessible`. Gli errori transitori non cambiano lo stato.
- **File a parti** (#87, P2): non ci sono copie intere ma parti, tutte necessarie e in ordine. `fetch_parts` scarica una parte alla volta, ne controlla dimensione e SHA-256 e la accoda a `partial/<blob_id>.parts`; il file intero viene poi verificato e pubblicato come gli altri. Le parti già accodate restano tra un passo e l'altro, quindi mentre TDLib scarica una parte (`InProgress`) il passo successivo riprende da lì; dopo un crash `reconcile` toglie il file e il download riparte dalla prima parte. Una parte con byte diversi non viene accodata e il download fallisce come corrotto. Una parte già nota come `missing` o `inaccessible` rende il file non scaricabile, e il download si ferma prima di scaricare qualunque parte. Il file ricomposto a metà resta solo per un download che può proseguire (TDLib ancora al lavoro, rete assente); una parte mancante o rifiutata, o byte diversi, lo tolgono, perché può pesare diversi GB (P3). Lo spazio temporaneo è il file intero più una parte. Prima di ogni parte il trasporto riceve una cornice (`download_frame`: byte già ricomposti, dimensione della parte e del file), così la barra conta l'intero file e non la sola parte che TDLib scarica; la cornice resta mentre TDLib lavora e si toglie alla fine. Le cartelle in Esplora file (`mirror.rs`) ricompongono il file allo stesso modo.

## Apertura ed export

- **Apertura** (dal 1 dicembre 2026, decisione dell'utente): «Apri» salva il file nella stessa cartella di «Scarica» e lo apre da lì con l'associazione di sistema. Così fuori dall'app ne esiste una sola copia. Su Windows usa `ShellExecuteW` con il percorso come argomento strutturato, altrove `xdg-open` o `open` con argv separati. Nessuna command line viene costruita da un nome remoto.
- **Copie già scritte** (`vault/copies.rs`, `config/local-copies.json`): GramVault ricorda dove ha scritto ogni versione e come era il file subito dopo: dimensione, data di modifica, data di creazione. Riaprire o riscaricare la stessa versione riusa quel file se è ancora lì, nella stessa cartella, con lo stesso nome (anche numerato) e invariato. Se solo le date sono cambiate, il file viene ricontrollato con SHA-256. Altrimenti si scrive una nuova copia numerata, prendendo i byte dalla cache verificata o scaricandoli e verificandoli prima. Il ricordo è solo un suggerimento: un file dell'utente non viene mai sostituito né cancellato.
- **`open-copies/`**: eliminata, nel codice e su disco. All'apertura dell'archivio la cartella lasciata dalle versioni precedenti viene cancellata; una copia ancora aperta in un'applicazione resta fino all'apertura successiva.
- **Export**: `export_node` scrive in un temporaneo esclusivo nella cartella di destinazione, ricontrolla l'hash, fa flush e poi rinomina secondo la politica scelta. `Skip` non tocca un file esistente. `Rename` sceglie `nome (n).ext`. `Replace` sostituisce in modo atomico. Se la sostituzione fallisce, per esempio con un file bloccato o una cartella con lo stesso nome, la destinazione resta intatta e il temporaneo viene rimosso.
- I nomi non validi su Windows, cioè dispositivi riservati, caratteri vietati e punto o spazio finale, vengono rifiutati da `ExportPath`.

## Lease, LRU e riparazione

- Un `Lease` impedisce l'evizione di un blob mentre un export o una copia lo legge. Le voci con `pinned` non vengono mai rimosse.
- L'evizione LRU è misurata in byte: rimuove le voci verificate meno recenti, senza pin né lease, finché la cache rientra nel budget. Gli accessi vengono scritti a gruppi (`flush_access`) e un accesso più vecchio non fa arretrare una voce.
- `reconcile` ripara dopo un crash: rimuove i file parziali, le voci senza file o lasciate a metà (`partial`, `evicting`, `missing`) e i file in `blobs/` che non hanno una voce.
- `usage` riporta i byte di blob, file parziali e quarantena.

## Cache di TDLib

Dal 29 novembre la copia di TDLib viene cancellata (`deleteFile`) appena non serve più. Succede dopo la verifica dell'impronta di un caricamento e dopo la copia di un download nella cache verificata o, dal 5 dicembre, nella copia per Esplora file, e solo se la copia sta nella cartella di TDLib, mai la copia di staging o un file dell'utente. In più, il driver applica ogni 10 minuti di inattività il limite di 256 MiB (`TDLIB_CACHE_TARGET`). Nelle Impostazioni, «Spazio su disco» mostra le due cache, e «Libera spazio» porta a zero la cache di TDLib, sempre risparmiando i file usati nell'ultima ora. La rilettura di un file aspetta ora fino a 120 secondi senza nuovi byte, non 120 secondi in tutto. Allo stesso modo, il completamento degli invii si ferma solo dopo 15 minuti senza avanzamento: un file grande su una linea lenta non viene più interrotto a metà.


I file scaricati da TDLib sono solo una sorgente temporanea: i byte verificati vivono nella cache di GramVault. `TdDocuments::limit_tdlib_cache` limita la cache di TDLib con `optimizeStorage`, usando i parametri dello schema fissato (`size` impostato, gli altri limiti ai valori predefiniti di TDLib). Non agisce, e risponde `Deferred`, mentre ci sono trasferimenti attivi o invii pendenti nell'adattatore. In più, TDLib non cancella i file creati nell'ultima ora (`TD_CACHE_IMMUNITY_SECONDS`), così un download che si sta ancora copiando nella cache verificata è protetto. `tdlib_cache_bytes` riporta la dimensione dei file di TDLib per la vista dell'uso del disco, accanto a `BlobCache::usage`. La dimensione si legge solo da una risposta `storageStatistics` esplicita.

## Da fare

- Provare il limite della cache di TDLib con la sessione reale.
- Collegare la corsia Download dello scheduler e le azioni della GUI (#24). Oggi `DownloadService` si usa su richiesta.
- Fare una prova sul canale reale con l'adattatore TDLib.
