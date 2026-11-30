# Eliminazione definitiva e svuotamento del cestino

Decisioni dell'utente del 30 novembre 2026:

- L'eliminazione definitiva può cancellare anche dal canale. Questo supera l'esclusione della prima versione scritta in `decisions/0001-v1-scope.md`.
- L'eliminazione definitiva si attiva nelle Impostazioni con l'interruttore «Eliminazione definitiva dal cestino», disattivato di default e salvato su questo PC.
- Con l'interruttore spento il cestino offre solo «Ripristina» e conserva tutto.
- Con l'interruttore acceso compaiono «Elimina definitivamente» e «Svuota cestino», che cancellano anche dal canale.
- Il motore accetta ancora `delete_remote = false` (togliere dall'archivio e lasciare i file sul canale), ma l'interfaccia non lo usa: un'eliminazione che non libera spazio farebbe solo perdere la possibilità di ripristinare.

Il cestino normale, invece, è solo un segno. L'evento `node_trash` imposta `deleted_at`: file, versioni e documenti sul canale restano dove sono, e «Ripristina» li rimette al loro posto.

La scelta viaggia nell'evento (`delete_remote`), così una ricostruzione dal canale rispetta quello che l'utente ha deciso al momento dell'eliminazione.

## Protocollo

- La mutazione v1 `node_purge { node_id, expected_revision, delete_remote }` corrisponde all'azione di dominio `Action::Purge`.
- Nei primi eventi di prova `delete_remote` non c'era: un campo assente si legge come `false`, cioè dati conservati.
- È valida solo per un nodo nel cestino. Una cartella si elimina solo quando non ha più figli, di nessun tipo.
- Il protocollo non era ancora pubblicato, quindi la versione resta 1. Una build precedente che legge un `node_purge` si ferma con `UnknownEventKind` invece di interpretarlo male.
- Le fixture v1 sono congelate byte per byte e non lo contengono. Il test `purge_event_round_trips_and_binds_to_the_vault` copre codifica, parsing e legame con il vault.

## Catalogo

Il catalogo passa alla versione di schema 8.

- **Migrazione.** Il CHECK di `operations.kind` accetta `node_purge`. Lo si cambia in place con `writable_schema`, la procedura documentata da SQLite per allargare un vincolo. Ricostruire la tabella riscriverebbe le foreign key delle quattro tabelle figlie mentre le foreign key sono attive. Prima della migrazione resta il backup automatico.
- **Applicazione di `node_purge`.** Cancella il nodo e le sue versioni. Checkpoint e ricostruzione non cambiano: il nodo non esiste più.
- **Contenuto rimasto senza versioni.** Esce dal catalogo (`blobs`, `remote_objects`, `cache_entries`). Nella stessa transazione, i suoi documenti dati vanno nella coda `remote_deletions`.
- **Contenuto conservato.** Resta come orfano, senza cancellazioni, se un altro file lo usa ancora (deduplica) oppure se un caricamento aperto ha in programma di riusarlo.
- **Ricostruzione dal canale.** Rigiocare gli eventi ripete gli stessi passi. Un documento già cancellato viene trovato assente e la sua riga chiusa come `skipped`.

## Comando

`FileOps::purge` riceve una selezione oppure tutto il cestino.

- Crea un'operazione per nodo: prima i figli, poi le cartelle. Ogni operazione dipende dalla precedente, quindi una cartella si elimina solo quando è già vuota.
- Se un'operazione fallisce, le successive restano in attesa. Si possono annullare dalla pagina Trasferimenti.
- Rifiuta la richiesta se uno dei nodi ha già una modifica non confermata o è dentro un job attivo.
- Il limite è di 10.000 nodi per richiesta.

## Canale

Uno step del vault elabora `remote_deletions`, venti righe alla volta. La migrazione 9 aggiunge la colonna `delete_remote`.

Una riga con `delete_remote = 0` toglie solo la copia locale e si chiude come `skipped`, senza bisogno di connessione: il documento resta sul canale, non più usato dall'archivio.

Per le righe con `delete_remote = 1`, solo con la connessione pronta:

1. legge il messaggio con `getMessage`;
2. lo cancella con `deleteMessages`, `revoke=true`, solo se è un documento dati confermato di questo vault con la dimensione attesa;
3. chiude la riga come `deleted`, oppure come `skipped` se il messaggio è assente o non è nostro;
4. rimuove la copia locale verificata.

Un errore temporaneo lascia la riga in coda per lo step successivo. La coda sopravvive ai riavvii.

`Session::expect_deletion` registra i messaggi che GramVault cancella da sé: questo invio annullato, un documento eliminato. Così la notifica `updateDeleteMessages` non revoca l'autorità e non chiede una nuova scansione completa. Il messaggio bootstrap non è mai tra i previsti.

Gli eventi già sul canale non si cancellano, perché la catena degli eventi resterebbe interrotta. Il nome del file resta quindi nella storia degli eventi del canale privato.

## Interfaccia

Con l'interruttore acceso, la vista Cestino mostra «Elimina definitivamente» sulla selezione e «Svuota cestino». Entrambi chiedono conferma e spiegano che l'azione non si può annullare. La pagina Trasferimenti mostra le operazioni come «Eliminazione definitiva».

## Prova

La prova sul canale si fa solo su file di prova scelti dall'utente.
