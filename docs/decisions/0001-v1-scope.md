# ADR 0001 — perimetro e limiti di GramVault v1

Stato: adottato come baseline di implementazione; nessuna funzionalità runtime ancora realizzata.

Data: 5 novembre 2026. Tracciamento: [issue #1 / GV-00](https://github.com/Mik1810/GramVault/issues/1).

## Contesto

Il [piano](../../PLAN.md) propone un explorer locale con Telegram come archivio di documenti e metadati recuperabili. Prima di implementare autenticazione, catalogo e trasferimenti servono regole univoche su autorità delle modifiche, compatibilità dei formati e uso delle risorse. Questo ADR stabilisce le decisioni applicative; non dichiara superati gli spike TDLib o i benchmark.

## Decisione sul prodotto

| Tema | Decisione v1 | Conseguenza |
| --- | --- | --- |
| Piattaforma | Windows x64, target Rust MSVC | UI/core in Rust, TDLib nativa C++; portabilità futura attraverso platform |
| Identità remota | Un account personale e un canale privato dedicato selezionato dall'utente | Nessun bot richiesto; verificare account/canale/permessi prima di ogni sessione di scrittura |
| Archivio attivo | Un vault attivo per processo | Vault e account hanno directory dati e riferimenti distinti; niente selezione implicita in un canale ambiguo |
| Writer | Un solo PC writer per vault e un committer sequenziale | Upload dei dati concorrenti, eventi di catalogo confermati uno alla volta |
| Organizzazione | Manuale, attraverso cartelle virtuali | Nessun watcher o sincronizzazione automatica delle directory locali |
| Esplorazione | Catalogo SQLite locale, figli lazy e pagine | Per aprire una cartella non si scansiona Telegram |
| Recupero | Bootstrap, eventi append-only e checkpoint | Catalogo ricostruibile finché i messaggi necessari sono accessibili |
| Cifratura | Nessuna cifratura applicativa di contenuti o metadati | Prototipo per dati non sensibili; cifratura richiede decisione/formato dedicati prima di tale utilizzo |
| Cancellazione | Cestino logico | Nessuna garbage collection o rimozione fisica automatica di messaggi nella v1 |

Un lock locale reale protegge la directory dati da due processi writer. Il writer_id del vault rimane stabile; il riavvio o il restore non ne generano automaticamente un altro. Il trasferimento su altro PC richiede che quello precedente sia spento, recovery e riconciliazione prima della scrittura. Non esiste una garanzia di esclusione distribuita offerta dal solo lock locale: due copie attive possono creare un fork, che va rilevato e non fuso automaticamente.

## Funzioni incluse ed escluse

Incluse: login personale/2FA secondo TDLib; selezione del canale; cartelle, breadcrumb, ricerca nome per prefisso; import/export di file e directory; download e apertura di copie; rename/move senza ri-upload; deduplicazione esatta; cestino/restore; coda persistente; lettura offline; checkpoint e recupero. I job directory sono batch riprendibili, non una singola transazione remota atomica.

Escluse: drive Windows virtuale, multiwriter, aggiornamento automatico dopo editing esterno, watcher di directory, file oltre il limite dell'account tramite chunking, ricerca nei contenuti, UI della cronologia versioni e cancellazione remota definitiva. Versioni e riferimenti restano nel modello per preservare contenuti e recupero.

Aggiornamento del 30 novembre 2026: per decisione dell'utente la cancellazione remota definitiva entra nella v1, come eliminazione definitiva dal cestino. Vedi [eliminazione definitiva](../PERMANENT_DELETE.md).

Nessuna funzione inclusa richiede un filesystem montato o più writer. Non serve un servizio esterno di coordinamento per il modello operativo scelto. Il catalogo/checkpoint non costituisce un backup indipendente dei byte né una promessa di disponibilità Telegram.

## Quattro versioni indipendenti

| Campo | Valore iniziale previsto | Dove vive | Regola di cambiamento |
| --- | --- | --- | --- |
| database_schema_version | 1 alla prima migrazione | Registro migrazioni SQLite locale | Migrazione transazionale con backup; DB più nuovo dell'app non aperto in scrittura |
| protocol_version | 1 | Bootstrap, eventi e documenti di controllo remoti | Cambi di envelope/semantica richiedono una versione supportata esplicitamente; versione ignota blocca replay/scrittura |
| normalization_version | 1 | Bootstrap e metadati del catalogo/checkpoint | Cambi alle equivalenze dei nomi richiedono controllo collisioni e migrazione esplicita |
| checkpoint_version | 1 | Root/header del checkpoint | Decoder separato; checkpoint non leggibile può essere ignorato solo se bootstrap e history permettono un recupero completo sicuro |

Il valore iniziale non significa che esistano già DB, serializer o decoder. La [specifica iniziale](../PROTOCOL_V1.md) va congelata con fixture e parser prima di M3.

Cambiare soltanto un indice o una tabella locale incrementa database_schema_version quando necessario, senza ricaricare documenti dati o riscrivere eventi remoti. Nessuna versione si deduce dalla versione dell'app. Il database può usare un campo di versione/registro locale equivalente, ma il significato deve restare quello descritto qui.

Normalization v1 = NFC, lowercase Unicode, NFC. Fissare le tabelle Unicode di entrambe le trasformazioni, compreso std se usato per lowercase, nella fase dominio/dipendenze. Un aggiornamento Rust non può cambiare silenziosamente l'equivalenza dei nomi. Non equivale al case folding completo o alla collation Windows.

## Limiti e default applicativi

Valori binari: 1 MiB = 1.048.576 byte; 1 GiB = 1.073.741.824 byte. Sono policy del client, non limiti di Telegram né risultati prestazionali.

| Chiave applicativa prevista | Default | Vincolo e comportamento |
| --- | --- | --- |
| max_depth | 256 | Root a profondità 0; un figlio aumenta di 1. Dopo move anche il discendente più profondo deve restare <= 256 |
| max_name_utf8_bytes | 255 | Nome logico originale UTF-8, non numero caratteri né dimensione del path Windows; vietati nome vuoto, separatori, NUL/controlli, punto e doppio punto |
| page_size | 200 righe | Prima pagina/default UI; API locale con limite massimo iniziale 1.000 e validazione intervallo 1–1.000 |
| max_uploads | 2 | Trasferimenti dati concorrenti; intero 1–8 nella configurazione iniziale |
| max_downloads | 2 | Come upload; limiti/attese del servizio possono ridurre la concorrenza effettiva |
| staging_budget_bytes | 10 GiB = 10.737.418.240 | Copie temporanee, hash e materiale necessario ai retry; include riserve dei job ammessi |
| verified_cache_budget_bytes | 5 GiB = 5.368.709.120 | Contenuti verificati e copie di apertura gestite dall'app; pin/lease non sono evincibili. **Ritirata l'11 dicembre 2026**: GramVault non tiene più copie proprie, la chiave viene letta e ignorata ([download](../CACHE.md)) |
| tdlib_cache_budget_bytes | 2 GiB = 2.147.483.648 | Cache TDLib separata; pulizia tramite API supportate senza toccare file attivi |
| min_free_disk_bytes | 1 GiB = 1.073.741.824 | Riserva libera da preservare nell'ammissione del lavoro; non è spazio preallocato o garantito contro altri programmi |

Profondità e lunghezza nome sono policy del vault pubblicate nel bootstrap: modificarle non è un semplice slider locale. Richiede una decisione compatibile di formato/vault; un client non può cambiare unilateralmente le regole di replay. Dimensione pagina, concurrency e budget sono configurazione locale modificabile e validata, senza eventi remoti.

Budget configurati in byte con conversione esplicita dalla UI. Vietare overflow, valori negativi, budget nulli per una funzione abilitata e concurrency fuori intervallo. Ridurre il budget sotto l'uso attuale non cancella file in uso: sospende nuove ammissioni ed evince solo materiale sicuro, spiegando l'eventuale eccedenza.

### Ammissione di un file e spazio reale

1. Controllare file regolare, dimensione e capacità Telegram effettiva dell'account; nessun limite di servizio hardcoded come garanzia universale.
2. Riservare atomicamente nel manager il numero di byte di staging richiesto, tenendo conto degli altri job già ammessi. Per dimensione sconosciuta, non iniziare uno staging illimitato nella v1.
3. Verificare sul volume di destinazione sia il budget logico disponibile sia spazio libero meno riserve concorrenti e riserva minima. Budget differenti non equivalgono a volumi differenti: se condividono disco, sommare le prenotazioni su quel volume senza contare due volte le allocazioni già presenti.
4. Rifiutare o lasciare in attesa prima di copiare/inviare byte se non può completarsi la preparazione. Un file più grande dell'intero budget staging richiede un aumento esplicito del budget, non attesa infinita.
5. Riconciliare riserve e temporanei al riavvio; rilasciare prenotazioni dopo cleanup sicuro, non prima di aver identificato chi usa i file.
6. Gestire comunque errori disco pieno durante copia/download: altri programmi possono consumare spazio dopo il controllo. Mai pubblicare un file parziale come verificato o completo.

Catalogo, log, snapshot/checkpoint, export nella destinazione utente e backup consumano ulteriore spazio: misurarlo separatamente e applicare controlli sul relativo volume. La somma dei tre budget non è il massimo uso totale dell'applicazione. Anche le operazioni amministrative devono preservare la riserva e avere un limite esplicito prima della loro implementazione.

## Semantica di apertura e lavoro offline

Aggiornamento del 1 dicembre 2026: «Apri» salva la copia nella cartella dei download, come «Scarica», e riusa una copia già scritta e intatta (vedi `docs/CACHE.md`); open-copies non viene più usata. Testo originale: Apri risolve versione/blob, scarica se necessario, verifica dimensione/hash e crea una copia in open-copies con nome esportabile. Il programma associato apre quella copia, non il blob immutabile della cache. Modifiche successive restano locali: una nuova versione richiede un'azione esplicita di import/caricamento. Nessun file viene eseguito tramite una shell costruita dal nome remoto.

Offline: leggere catalogo confermato e file in cache; tenere nuove intenzioni locali come pendenti e non confermate. Al ritorno online rivalidare le precondizioni prima del commit. Disponibilità offline, completamento del download e conferma del catalogo sono stati diversi.

## Contratto read_only_reason

Il modello futuro conserva un insieme di blocchi attivi e presenta un motivo primario deterministico. read_only_reason non deve essere un booleano senza spiegazione. In sola lettura si possono consultare metadati e copie già verificate; nessun nuovo upload di dati, invio eventi, bootstrap, checkpoint o cancellazione remota. Intenzioni esistenti restano preservate e sospese. Il download resta consentito solo se account/permessi lo permettono.

| Codice stabile | Trigger | Come sbloccare |
| --- | --- | --- |
| unknown_protocol | Bootstrap/evento necessario con versione o tipo non supportato | Client compatibile e replay validato; non saltare l'evento |
| event_gap | Manca un evento necessario alla catena | Riconciliazione completa o checkpoint valido che permetta una ricostruzione coerente; se non risolto resta sola lettura |
| event_fork | Stessa seq/event_id/operation_id con hash differenti o previous hash incompatibile | Diagnosi/risoluzione esplicita; nessun ramo selezionato automaticamente |
| writer_mismatch | Identità writer diversa da quella autorizzata nel bootstrap o restore non ancora autorizzato a scrivere | Fermare altro writer, verificare identità e head; cambio writer non è automatico nella v1 |
| insufficient_permissions | Mancano permessi richiesti per pubblicare nel canale | Ripristinare permessi e verificarli nuovamente prima di riprendere |

Ordine del motivo primario se più blocchi: unknown_protocol, event_fork, event_gap, writer_mismatch, insufficient_permissions. I blocchi si rimuovono solo dopo verifica della causa risolta, non dopo un semplice riavvio o un pulsante Forza. L'implementazione aggiungerà motivi locali per DB non supportato/corrotto senza confonderli con il protocollo remoto.

Disconnessione temporanea e event_unknown sono sospensioni operative distinte: non autorizzano un nuovo invio mutante o un salto di sequenza e non significano archivio vuoto/corrotto. Mantenere intenzioni e byte evento fino a riconciliazione.

## Conseguenze e alternative

Il writer unico e il commit seriale limitano parallelismo dei metadati, in cambio di replay deterministico e conflitti rilevabili. La cache locale richiede disco per copie immutabili ma evita che l'editing esterno invalidi gli hash. La cifratura futura non è un semplice flag: cambia formato, metadati, dedup e recupero chiavi.

Alternative rinviate: bot come unico accesso, server di coordinamento, multiwriter/CRDT e filesystem virtuale. Nessuna è richiesta dal perimetro v1. Non aggiungere strutture dati avanzate prima di misurare un limite concreto degli indici SQLite e delle cache bounded.

## Verifica e prossimi passi

La [registrazione della verifica GV-00](../validation/GV-00.md) mappa ogni requisito della issue a questo ADR e agli altri deliverable. La validazione di questa issue è documentale: niente test Rust/TDLib o benchmark dichiarati eseguiti.

- [Issue #2](https://github.com/Mik1810/GramVault/issues/2): ambiente/toolchain, build TDLib e licenze effettive.
- [Issue #3](https://github.com/Mik1810/GramVault/issues/3): workspace, percorsi, lock e configurazione.
- [Issue #11](https://github.com/Mik1810/GramVault/issues/11): congelamento del protocollo con parser e fixture prima di usarlo.
