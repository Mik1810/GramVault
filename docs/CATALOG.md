# Catalogo SQLite — GV-07

SQLite conserva metadati locali. `blobs` contiene solo `vault_id`, `blob_id`, `sha256`, `size`: nessun contenuto PDF, video o altro file utente. Gli UUID e gli hash sono valori binari di 16 e 32 byte; `outbox.event_bytes` conserva documenti evento tecnici limitati a 1 MiB. Cache e staging indicano percorsi esterni al database.

## Avvio e proprietà della connessione

`AppRuntime::open` valida la configurazione, acquisisce il `WriterLock` della directory account/vault e solo dopo apre `catalog/catalog.sqlite3`. Il catalogo sposta il guard nel thread `gramvault-catalog`, insieme all'unica connessione. Le risposte viaggiano su oneshot Tokio, le richieste su mpsc bounded (64 predefinite, massimo 1024). Una coda piena restituisce `Busy`; nessuna Connection è condivisa tramite mutex con la UI.

L'avvio è sincrono: una futura GUI dovrà eseguirlo fuori dal thread di rendering. Le normali API del handle sono asincrone. Il proprietario `Catalog` arresta e unisce il thread anche se esistono handle clonati: interrompe SQLite, chiude la coda e scarta le richieste pendenti. Il lock viene rilasciato dopo la connessione. Gli handle superstiti restituiscono `Closed`.

## Durabilità e migrazioni

La connessione registra la funzione deterministica e innocua `gv_name_key`, basata sulla policy Unicode v1, e abilita `foreign_keys=ON`, `trusted_schema=OFF`, WAL, `synchronous=FULL`, busy timeout finito (5 secondi predefiniti). L'effettiva configurazione viene riletta. Auto-checkpoint: 1000 pagine; journal size limit: 16 MiB. Il checkpoint esplicito e quello di arresto sono PASSIVE; lettori esterni con snapshot aperti possono comunque trattenere WAL più grandi. `info()` espone dimensione WAL e versione effettiva di SQLite, `checkpoint()` restituisce i contatori SQLite.

Le migrazioni sono SQL incorporato con terminatori LF, ledger SHA-256 e `application_id`. Le prime quattro revisioni coprono core, operazioni, navigazione e stati persistenti. GV-11 aggiunge il buffer di replay e gli indici delle ricevute (`user_version=5`). La 6 aggiunge il riuso dei blob negli upload. La 7 (GV-17) aggiunge ai job radice, job sorgente, data di creazione e posizione degli elementi, con trigger che rendono immutabile il piano e conservano l'audit (`user_version=7`). Un DB estraneo, una cronologia alterata o uno schema più nuovo fermano l'avvio.

Prima di aggiornare un DB gestito esistente, la SQLite backup API copia anche i commit ancora nel WAL. La copia usa passi di 256 pagine, deadline, verifica del budget disponibile, quick_check, controllo del ledger e sync del file. Il timeout riguarda il ciclo di copia, non promette un limite temporale assoluto alla successiva verifica di integrità. Una copia incompleta viene rimossa; un backup riuscito resta disponibile anche se la migrazione fallisce. I file si trovano in `backups/catalog-vN-to-vM-UUID.sqlite3`. Il controllo spazio è una stima preventiva, non una prenotazione esclusiva del disco.

Tutte le migrazioni pendenti, ledger e versione vengono aggiornati in un'unica transazione IMMEDIATE. Un errore lascia lo schema precedente. Non ripristinare copiando sopra un DB aperto: arrestare il runtime, conservare DB/WAL/SHM precedenti e usare una copia verificata. Una copia più vecchia verrà nuovamente migrata all'avvio.

## Schema e invarianti

Le 15 tabelle richieste dalla #8 sono STRICT, più `schema_migrations`. FK composte impediscono collegamenti fra vault diversi; FK differite rendono atomiche le coppie vault/root e file/versione corrente. Le versioni devono appartenere al file indicato. Root unica, nomi attivi unici per genitore, forma file/directory, dimensioni non negative e limiti INTEGER sono vincolati nel DB. Trigger verificano genitore directory, root designata, name_key e policy sul nome.

`SqlTreeView` applica le regole del dominio dentro una transazione coerente: esistenza, nomi, profondità e cicli rimangono anche controlli applicativi. La traversata legge tutti i figli, compresi quelli cestinati, in blocchi keyset di 128 elementi. Gli indici separano questa scansione dalle query ordinate sui figli attivi e dalla ricerca per intervallo BINARY. I test usano EXPLAIN QUERY PLAN sulle query effettive, senza affermare prestazioni misurate su milioni di righe.

`create_local_vault` crea solo una seed locale esplicita. `materialize_directory/file` persiste metadati già autorevoli, con validazione e transazioni brevi; non costituisce un commit remoto. Queste API non vengono esposte come azioni utente nella CLI. Avviare l'app crea lo schema vuoto, senza inizializzare un vault Telegram o scrivere nel canale.

## Confini successivi

La #9 aggiunge [API di navigazione e ricerca](NAVIGATION.md) con cursori opachi e invalidazione. La #10 introduce [intenzioni e transizioni outbox](OPERATIONS.md). La #12 collega [reducer e commit atomico](validation/GV-11.md) alla porta di trasporto che verrà integrata con gli invii reali.
