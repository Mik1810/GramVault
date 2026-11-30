# Rinomina, spostamento, cestino e ripristino — GV-17 / #18

Codice: `crates/app/src/usecases.rs`, `crates/app/src/usecases/jobs.rs`, `crates/catalog/src/jobs.rs`, migrazione `0007_jobs.sql`.

## Comandi

`FileOps` salva ogni comando come intenzione con la revisione attesa del nodo. La validazione del dominio avviene subito, per dare un riscontro alla UI: un errore come un ciclo, la profondità, un conflitto di nome o una revisione cambiata non crea alcuna operazione. La stessa validazione si ripete nel catalogo prima di congelare l'evento.

- **Rinomina**: cambia nome, chiave del nome e revisione del solo nodo. Nessun documento dati viene toccato.
- **Spostamento**: cambia il genitore e la revisione del solo nodo. I discendenti mantengono righe e revisioni: il modello salva solo il puntatore al genitore, quindi non ci sono percorsi da riscrivere. Il controllo di cicli e profondità visita comunque il sottoalbero.
- **Cestino di un file**: un'operazione che imposta `deleted_at` tramite evento e conserva versione e blob.
- **Cestino di una cartella**: un job persistente (`jobs` e `job_items`). Il piano elenca i discendenti attivi dal livello più profondo alla radice, cioè ogni figlio prima del suo genitore, e viene registrato una volta sola. I nodi già nel cestino non ne fanno parte. Il reducer rifiuta comunque di cestinare una cartella con figli attivi.
- **Ripristino**: un file viene ripristinato con un'operazione. Una cartella ripristina, genitori prima dei figli, esattamente i nodi che l'ultimo job di cestino ha spostato. I nodi cestinati prima da altre operazioni restano nel cestino.
- **Collisione al ripristino**: viene segnalata prima di creare qualsiasi job, mai risolta sovrascrivendo. L'utente sceglie un altro nome o un'altra cartella (`RestoreTarget`).
- **Eliminazione definitiva e svuotamento del cestino**: `node_purge`, un'operazione per nodo, prima i figli e poi le cartelle. Il contenuto che nessun'altra versione usa viene cancellato anche dal canale. Vedi [eliminazione definitiva](PERMANENT_DELETE.md).

## Job

- `JobRunner::advance` esegue un elemento alla volta e attende che la sua operazione sia completata prima di passare al successivo. Gli stati di job ed elementi sono persistiti e mostrano l'avanzamento parziale.
- L'ID dell'operazione di ogni elemento è derivato da job e nodo (UUID versione 8 da SHA-256). Dopo un crash il job ritrova l'operazione già inviata invece di inviarne una seconda. Un nodo che è già nello stato richiesto viene segnato `skipped`, senza agire due volte.
- Un job attivo (`queued`, `running`, `paused`) è il lease sul suo sottoalbero. `FileOps` rifiuta i comandi su nodi dentro il sottoalbero o su suoi antenati. Il lease è nel database, quindi vale anche dopo un riavvio. `advance_all` riprende i job attivi all'avvio.
- Se una modifica esterna invalida il piano, per esempio un nuovo figlio in una cartella da cestinare, il job va in pausa con un motivo stabile (`new_children`, `name_conflict`, `node_changed`, `parent_trashed`) e non salta nessun elemento. `resume` lo rivalida. `cancel` rilascia il lease e un nuovo comando ricalcola il piano.
- Un'operazione di un elemento che fallisce fa fallire il job. Gli elementi già completati restano come sono.

## Invalidazione

Le pagine di navigazione, la ricerca e i breadcrumb dipendono dalla revisione del catalogo e vengono invalidati dall'applicazione degli eventi (GV-08). La cache dei contenuti non viene toccata: rinomina, spostamento e cestino non cambiano i blob.

## Da fare

- Avviare `JobRunner` dal runtime desktop dopo ogni completamento dello scheduler (#23) e mostrare nella UI i job, le pause e la scelta del nome in caso di collisione (#24).
- Applicare una politica batch per le collisioni di più radici nella stessa selezione (#24).
