# GramVault — guida di implementazione passo per passo

Versione 1 — 5 novembre 2026. Si accompagna al [piano architetturale](../PLAN.md).

Questa è una specifica di lavoro, non un'applicazione già funzionante. Alberi di directory, nomi dei moduli, tipi Rust, SQL e comandi dei futuri strumenti sono contratti proposti da implementare. Non esistono ancora Cargo workspace, CLI o migrazioni. Gli snippet vanno trasformati in codice e verificati con i test indicati; i nomi/parametri TDLib devono corrispondere allo schema della build fissata in M0.

## Come usare questa guida

Seguire i passi nell'ordine delle dipendenze. Ogni passo specifica cosa scrivere, come eseguirlo e cosa deve risultare prima di procedere. Prima rendere recuperabile il core, poi costruire la UI. Non usare il canale con dati importanti per le prove di crash.

| Milestone | Passi | Incremento verificabile |
| --- | --- | --- |
| M0 | [0–2](#passo-0--registrare-le-decisioni-e-i-limiti) | Ambiente e workspace riproducibili |
| M1 | [3–5](#passo-3--implementare-ladattatore-json-tdlib) | CLI TDLib e prove reali minime |
| M2 | [6–9](#passo-6--implementare-tipi-e-regole-del-dominio) | Dominio, database, query e outbox |
| M3 | [10–12](#passo-10--definire-il-formato-remoto-v1) | Formato eventi, reducer, fake Telegram |
| M4 | [13–18](#passo-13--staging-hashing-e-deduplicazione) | Upload, download, cache, organizzazione e batch |
| M5 | [19–21](#passo-19--scansione-history-e-osservazioni-remote) | History, checkpoint, restore e riconciliazione |
| M6 | [22–24](#passo-22--costruire-il-ponte-tra-core-e-gui) | GUI e flussi completi |
| M7 | [25–28](#passo-25--matrice-di-verifica-obbligatoria) | Verifica, benchmark, packaging e rilascio |
| Dopo v1 | [29](#passo-29--come-affrontare-le-estensioni) | Estensioni con prerequisiti |

## Passo 0 — registrare le decisioni e i limiti

**Produrre:** `docs/decisions/0001-v1-scope.md`, `docs/DEPENDENCIES.md` e, prima di M3, `docs/PROTOCOL_V1.md` estratto dai passi 10–11.

Baseline documentale GV-00: [ADR adottato](decisions/0001-v1-scope.md), [registro dipendenze](DEPENDENCIES.md), [protocollo iniziale](PROTOCOL_V1.md) e [verifica](validation/GV-00.md). I passi successivi devono trasformare questi contratti in codice e prove eseguite; le versioni native e il wire format completo restano da fissare nelle rispettive issue.

1. Scrivere le assunzioni: Windows x64; un vault attivo; un solo PC writer; canale privato dedicato; archivio gestito manualmente; nessuna cifratura applicativa v1.
2. Separare `database_schema_version`, `protocol_version`, `normalization_version` e `checkpoint_version`. Cambiare lo schema locale non deve obbligare a riscrivere i file remoti.
3. Fissare: profondità massima 256, nome logico massimo 255 byte UTF-8, pagina 200 righe, concorrenza iniziale 2 upload/2 download. Sono policy iniziali configurabili, non limiti Telegram.
4. Fissare budget iniziali proposti: staging 10 GiB, cache verificata 5 GiB, cache TDLib 2 GiB, spazio libero di riserva 1 GiB. Consentire di modificarli; rifiutare in anticipo un file che non può essere preparato entro il budget disponibile.
5. Documentare cosa si intende per file aperto: copia locale modificabile, senza upload automatico delle modifiche.
6. Prevedere una modalità `read_only_reason` per protocollo sconosciuto, gap eventi, fork, writer differente o permessi insufficienti.

**Verifica:** nessuna funzione MVP dipende implicitamente da multiwriter, unità virtuale o backup garantito dal servizio. Se servono dati sensibili, ridefinire il formato cifrato prima di caricare l'archivio reale.

## Passo 1 — preparare toolchain e TDLib su Windows

**Produrre:** `rust-toolchain.toml`, istruzioni build native e registro dipendenze.

1. Verificare Rust, Cargo, Git, Visual Studio Build Tools per C++ con Windows SDK e CMake. Usare target MSVC x64 coerente per applicazione e DLL.
2. Installare gli strumenti mancanti durante l'implementazione; questo documento non effettua installazioni. Il controllo del checkout non ha individuato rustc/cargo nel PATH della sessione corrente.
3. Seguire il [build generator ufficiale TDLib](https://tdlib.github.io/td/build.html), selezionando Windows e il compilatore scelto. Non inventare una riga CMake universale per tutte le versioni.
4. Fissare commit/tag TDLib, schema `td_api.tl`, hash della DLL, modalità build e dipendenze runtime. Conservare script build ripetibile, non una DLL di provenienza ignota.
5. Usare una sola famiglia JSON API: `td_create_client_id`, `td_send`, `td_receive`, `td_execute`. Registrare le firme della build effettiva. Non mescolare con `td_json_client_*` legacy.
6. Caricare `tdjson.dll` da un percorso assoluto del pacchetto. Il primo smoke test verifica simboli, versione e chiusura, senza richiedere login.
7. Ottenere api_id/api_hash seguendo la [procedura Telegram](https://core.telegram.org/api/obtaining_api_id). Inserirli tramite configurazione locale/storage credenziali, mai nel repository. Non sono un bot token.
8. Verificare licenze della build e dei componenti distribuiti; registrare l'esito in DEPENDENCIES.

**Verifica:** un eseguibile minimo carica la DLL su Windows pulito senza dipendere dal PATH del PC di sviluppo. Annotare le versioni realmente provate; una pagina online non dimostra compatibilità binaria.

## Passo 2 — creare workspace, percorsi e logging

**Produrre:** workspace con questa direzione delle dipendenze.

```text
Cargo.toml                      workspace e dipendenze condivise
Cargo.lock                      tracciato per l'applicazione
rust-toolchain.toml
crates/
  domain/src/                   ID, nomi, invarianti, errori
  protocol/src/                 wire format, hash, reducer puro
  catalog/src/                  SQLite, migrazioni, query, outbox
  telegram/src/                 FFI, receive loop, auth, mapping
  app/src/                      orchestrazione e use case
  platform/src/                 credenziali, lock, percorsi, shell
apps/
  cli/src/                      diagnostica e recovery prima della GUI
  desktop/src/                  egui/eframe
tests/fixtures/                 eventi e checkpoint senza credenziali
benchmarks/                     generatori e risultati riproducibili
docs/decisions/
```

1. Creare i crate con `cargo new --lib` e `cargo new --bin`; definire i membri nel Cargo.toml root. Non collegare desktop direttamente alle tabelle SQL.
2. Aggiungere dipendenze minime per milestone. Pin compatibili fra egui, eframe ed egui_extras. Abilitare per rusqlite le feature necessarie, verificando la versione SQLite incorporata e l'eventuale FTS5.
3. Centralizzare le impostazioni in `AppConfig`: budget, concurrency, log level, data directory. Rifiutare configurazioni negative o fuori intervallo.
4. Usare la cartella applicativa Windows risolta da platform, non il cwd: `config`, `catalog`, `tdlib`, `staging`, `cache`, `open-copies`, `logs`, `backups`.
5. Separare le directory per account/vault. Per la v1 si può avere un catalogo per vault, mantenendo comunque vault_id nelle chiavi.
6. Applicare un lock esclusivo del processo alla directory dati prima di aprire il catalogo in scrittura. Conservare l'handle aperto fino allo shutdown; un file con PID scritto dentro non è un lock sufficiente.
7. Impostare tracing con operation_id/request_id; oscurare numeri, codici, password, api_hash, chiavi, caption e percorsi di default. I dettagli dei file compaiono solo nella diagnostica esplicitamente abilitata.
8. Preparare `.gitignore` per target, directory dati, `.env`, log, sessioni e binari nativi locali; non ignorare Cargo.lock.

**Verifica:** due processi non possono modificare lo stesso catalogo; test e avvio non dipendono dalla directory corrente; i log di login fallito non contengono segreti.

## Passo 3 — implementare l'adattatore JSON TDLib

**File:** `telegram/src/ffi.rs`, `client.rs`, `requests.rs`, `updates.rs`.

1. Isolare tutto l'unsafe in ffi.rs. Conservare la libreria caricata finché esistono chiamate/receive loop. Copiare immediatamente la stringa restituita dal receive nella memoria Rust prima della chiamata successiva prevista dal contratto C.
2. Eseguire `td_receive` da un solo thread. Il ciclo usa timeout breve e inoltra risposte e aggiornamenti in ordine. Non chiamare receive in parallelo da task diversi. Riferimento: [interfaccia JSON](https://core.telegram.org/tdlib/docs/td__json__client_8h.html).
3. Generare request_id monotono e passarlo in `@extra`. Una HashMap correla request_id a oneshot di risposta e deadline.
4. Mantenere `@client_id` per instradare le risposte del client corretto. Rappresentare gli interi TDLib con tipi Rust appropriati; non convertirli in f64 o in numeri JavaScript intermedi.
5. Estrarre il tipo da `@type`. Un errore TDLib diventa un errore tipizzato con codice, descrizione oscurata e classificazione retry/permesso/auth/parametri.
6. Gestire aggiornamenti ignoti senza panic, registrandone solo il tipo. Richieste necessarie al flusso devono avere deserializzazione rigorosa dei campi utilizzati.
7. Non usare un broadcast lossy per aggiornamenti di invio/delete/file. Il dispatcher registra le osservazioni importanti nel catalogo prima di notificare componenti UI. Se il canale interno si satura, applicare backpressure e fermare nuove richieste; non scartare silenziosamente.
8. Conservare un breve registro delle conferme non ancora correlate: un update può arrivare prima che il consumer abbia registrato il messaggio restituito da sendMessage. Correlare anche tramite marker e operation_id.
9. Su timeout della oneshot rimuovere il waiter, ma non dichiarare cancellata l'operazione remota: la risposta può arrivare dopo. Gli effetti di rete vengono riconciliati a un livello superiore.
10. Shutdown: fermare nuovi comandi, richiedere close tramite la build adottata, attendere authorizationStateClosed con deadline, poi terminare ricevitore e rilasciare DLL. close non equivale a logOut.

**Verifica:** risposta con @extra risolve soltanto la richiesta corretta; update senza @extra non viene perso; JSON malformato e timeout non causano deadlock; chiusura non usa memoria già rilasciata.

## Passo 4 — autenticazione e selezione del canale

**File:** `telegram/src/auth.rs`, `app/src/session.rs`.

1. Modellare gli stati auth esposti dalla versione TDLib scelta: parametri, eventuale chiave DB, telefono, codice, password, eventuali richieste email/altri metodi, ready, logging out, closing, closed. Non assumere che il codice arrivi sempre via SMS.
2. Reagire agli updateAuthorizationState, anziché inviare tutti i comandi di login in sequenza fissa. La UI/CLI presenta soltanto l'input richiesto dallo stato corrente.
3. Impostare directory database/files, metadati applicazione e api_id/api_hash nei parametri della build fissata. Le API TDLib possono cambiare fra build: mantenere un test delle richieste serializzate contro lo schema adottato.
4. Generare un segreto locale per il DB TDLib, quando previsto dalla build, e conservarlo con la protezione del sistema operativo. Non riutilizzarlo come chiave di cifratura dei file.
5. In ready identificare l'account e caricare/paginare i canali accessibili. Verificare tipo canale privato, appartenenza e permesso effettivo di pubblicazione.
6. Alla selezione salvare account_id/chat_id e verificare l'assenza o la presenza di bootstrap GramVault. Non inizializzare un vault in un canale che contiene già un altro vault senza selezione esplicita.
7. Distinguere disconnessione temporanea, revoca sessione e logout richiesto. Su logout chiudere job e rimuovere i segreti di sessione secondo policy, senza eliminare automaticamente i file esportati dall'utente.

**Verifica:** login con e senza 2FA, codice errato, riavvio già autenticato, permessi revocati, canale errato e sessione invalidata producono stati comprensibili e nessun invio nel canale sbagliato.

## Passo 5 — completare lo spike CLI reale

**Produrre:** sottocomandi diagnostici futuri `auth`, `inspect-channel`, `upload-probe`, `download-probe`, `history-probe`. Questi nomi non indicano tool già esistenti.

1. Inviare un documento piccolo da un canale di prova, con marker riconoscibile.
2. Salvare il messaggio temporaneo eventualmente restituito. Attendere updateMessageSendSucceeded e sostituire l'ID temporaneo con quello definitivo; gestire anche fallimento invio. Vedere [conferma](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1update_message_send_succeeded.html).
3. Non considerare l'upload completo del file come prova dell'invio del documento: sono due stati diversi.
4. Rileggere il messaggio dal server, ricavare il documento/file TDLib, scaricarlo e confrontare SHA-256 con il sorgente.
5. Riavviare, ritrovare il messaggio tramite chat/message ID e verificare nuovamente il download.
6. Provare una disconnessione durante invio e registrare l'ordine reale degli update senza loggare segreti.
7. Provare history paginata, cancellazione remota e differenza fra eliminazione cache e cancellazione permanente.
8. Annotare limiti osservati, build e condizioni dell'account, senza trattarli come limiti universali. Se l'API non espone un limite facilmente consumabile, mantenere un adattatore di capacità aggiornabile e gestire comunque il rifiuto del server.

**Uscita M1:** sessione, lifecycle invio, ID finali, history e download sono dimostrati realmente. Non costruire il protocollo affidandosi solo a mock di assunzioni non provate.

## Passo 6 — implementare tipi e regole del dominio

**File:** `domain/src/{ids,names,nodes,commands,errors}.rs`.

1. Definire newtype distinti per VaultId, NodeId, BlobId, VersionId, OperationId, EventId, WriterId e Hash256. Nel DB UUID come 16 byte, hash come 32 byte; sul wire UUID testuali canonici e hash esadecimale lowercase.
2. Distinguere LogicalName da ExportPath. Un nome logico non contiene slash, backslash, NUL o controlli; non può essere vuoto, `.` o `..`; il limite v1 è espresso in byte UTF-8.
3. Implementare `name_key = NFC(lowercase(NFC(name)))` con libreria/versione fissata. Fissare anche le tabelle Unicode usate dal lowercase, incluse quelle della toolchain se si usa std: aggiornare Rust non deve cambiare silenziosamente normalization_version=1. Aggiungere fixture di compatibilità; un cambio semantico richiede migrazione/versione esplicita. Non usare NOCASE di SQLite per simulare una policy Unicode completa.
4. Vietare root move/delete, parent non-cartella, parent di altro vault, profondità oltre limite e ciclo. Il controllo move risale dal nuovo parent fino alla root prima di modificare. Per rispettare il limite anche sui discendenti, calcolare l'altezza del sottoalbero con una visita/CTE ricorsiva e verificare nuova profondità + altezza <= 256. Questo controllo può costare O(nodi del sottoalbero); eventuali cache di altezza arrivano solo dopo misurazioni e devono restare corrette dopo ogni move.
5. Per ogni comando includere revisioni attese dove esistono nodi da modificare. Le revisioni dei nodi iniziano da 1 e crescono sulle modifiche al nodo; gli inserimenti figli non cambiano automaticamente la revisione del parent.
6. Definire errori stabili: NameConflict, InvalidName, RevisionMismatch, MissingParent, Cycle, TooDeep, ReadOnly, RemoteUnavailable, SourceChanged, DiskBudgetExceeded, IntegrityMismatch, UnknownProtocol e Conflict.
7. Lasciare path e traduzione messaggi alla UI/platform. Il dominio restituisce errori con campi, non testo localizzato.

**Verifica:** casi Unicode equivalenti per NFC, lowercase non ASCII, nomi riservati in export, spostamenti circolari e revisioni obsolete. Documentare che la policy non replica esattamente il filesystem Windows.

## Passo 7 — implementare SQLite e migrazioni

**File:** `catalog/src/{actor,migrations,queries,transactions}.rs`; migrazioni in `catalog/migrations/`.

### Connessioni e durabilità

1. Un thread catalog possiede la connessione di scrittura rusqlite. Comandi via mpsc bounded, risposte oneshot; non usare una Connection condivisa dietro mutex sul thread UI.
2. Configurare foreign_keys=ON, journal_mode=WAL, synchronous=FULL e busy_timeout su ciascuna connessione pertinente. Mantenere transazioni brevi e controllare checkpoint/growth del WAL.
3. Una sola connessione è sufficiente inizialmente. Introdurre lettori aggiuntivi solo se misurazioni mostrano blocchi fra query e scritture.
4. Migrazioni numerate, checksum e transazioni; interrompere l'avvio se il DB è più nuovo dell'app. Prima di migrare usare la backup API, non copiare un file DB attivo ignorando il WAL.

### Tabelle da realizzare

Questo è il contratto delle colonne; scrivere le migrazioni SQL complete con CHECK, FK e indici prima di usare il DB.

| Tabella | Colonne essenziali e vincoli |
| --- | --- |
| vaults | vault_id PK, account_id INTEGER, chat_id INTEGER, root_id, writer_id, protocol_version, normalization_version, head_seq INTEGER >= 0, head_hash BLOB(32), read_only_reason nullable |
| nodes | vault_id, node_id, parent_id nullable solo per root, kind file/dir, name, name_key, revision >= 1, current_version_id nullable, deleted_at nullable; PK(vault_id,node_id), FK parent composta |
| blobs | vault_id, blob_id, sha256 BLOB(32), size INTEGER >= 0; PK(vault_id,blob_id), UNIQUE(vault_id,sha256,size) |
| versions | vault_id, version_id, node_id, blob_id, created_at; PK composta, FK a nodo/blob del medesimo vault |
| remote_objects | vault_id, blob_id, chat_id, message_id, availability, last_checked_at; PK(vault_id,chat_id,message_id), FK blob |
| operations | operation_id PK, vault_id, kind, payload_json, state, created_at, attempts, not_before, last_error, cancel_requested |
| transfers | transfer_id PK, operation_id FK, direction, phase, staging_path, temp_message_id, final_message_id, td_file_id accessorio, bytes_total, bytes_done, priority |
| outbox | operation_id PK/FK, vault_id, seq, event_id, prev_hash, event_hash, event_bytes BLOB, state, temp_message_id, final_message_id; UNIQUE(vault_id,seq) e event_id |
| applied_events | vault_id, seq, event_id, operation_id, event_hash, prev_hash, message_id; PK(vault_id,seq), UNIQUE(vault_id,event_id), UNIQUE(vault_id,operation_id) |
| observations | vault_id, chat_id, message_id, marker_type, marker_operation_id, raw_document_hash, validation_state; PK composta |
| cache_entries | vault_id, blob_id, path, size, verified_at, last_access, pinned, state; PK composta |
| jobs | job_id PK, vault_id, kind, state, manifest_path, progress_cursor, summary_json |
| job_items | job_id, item_id, parent_item_id, source/destination, operation_id, state, error; PK(job_id,item_id) |
| checkpoints | vault_id, checkpoint_id, seq, head_hash, root_message_id, state, created_at; PK composta |
| scan_state | vault_id, scan_kind, upper_message_id, cursor_message_id, scan_generation, complete |

Creare prima nodes e versions con FK reciproche differibili oppure aggiungere il vincolo current_version attraverso la strategia supportata dalle migrazioni. Inserire nodo/versione e impostare current_version nella stessa transazione. L'ID della root va allocato prima dell'inserimento: vault e root possono richiedere FK differite. Evitare FK circolari immediate impossibili da popolare.

Indici iniziali proposti:

```sql
CREATE UNIQUE INDEX ux_nodes_active_name
ON nodes(vault_id, parent_id, name_key)
WHERE deleted_at IS NULL AND parent_id IS NOT NULL;

CREATE INDEX ix_nodes_children
ON nodes(vault_id, parent_id, name_key COLLATE BINARY, node_id)
WHERE deleted_at IS NULL;

CREATE INDEX ix_nodes_search
ON nodes(vault_id, name_key COLLATE BINARY, node_id)
WHERE deleted_at IS NULL;

CREATE INDEX ix_operations_ready
ON operations(vault_id, state, not_before, created_at);

CREATE INDEX ix_observations_operation
ON observations(vault_id, marker_operation_id, marker_type);
```

La root, con parent NULL, non è protetta dall'unicità dei nomi dei figli: aggiungere un indice unico parziale su vault_id WHERE parent_id IS NULL e validare root_id/kind nel reducer. I CHECK devono verificare lunghezze UUID/hash e combinazioni file/dir; l'integrità dell'albero e la corrispondenza current_version al nodo richiedono anche controlli applicativi.

**Verifica:** migrazione su DB vuoto e versione precedente; rollback con fault injection; foreign_key_check; duplicato nome respinto; root doppia respinta; nodi di vault diversi non collegabili. Fare EXPLAIN QUERY PLAN sulle query effettive, non solo verificare che gli indici esistano.

## Passo 8 — query, paginazione e ricerca

**File:** `catalog/src/queries/{children,search,ancestors}.rs`.

1. Prima pagina con ORDER BY name_key COLLATE BINARY, node_id e LIMIT; pagina successiva con cursore che include stessa collation, chiave e ID.
2. Legare il cursore a vault, cartella, filtri, ordinamento e generazione/head locale. Se cambia il catalogo, invalidare la vista e ricaricare dalla prima pagina, evitando salti invisibili.
3. Restituire al massimo limit+1 righe per sapere se esiste una pagina successiva, senza COUNT(*) per ogni refresh.
4. Aggiungere join della sola versione corrente per dimensione/stato. Misurare il costo prima di denormalizzare.

```sql
SELECT node_id, name, kind, revision
FROM nodes
WHERE vault_id = :vault AND parent_id = :parent
  AND deleted_at IS NULL
  AND (name_key, node_id) > (:last_key, :last_id)
ORDER BY name_key COLLATE BINARY, node_id
LIMIT :page_plus_one;
```

Per la prima pagina usare una query senza il predicato cursore, anziché inventare un ID minimo valido in ogni rappresentazione.

5. Prefisso: normalizzare l'input; lower bound = prefisso. Calcolare il successore lessicografico incrementando l'ultimo scalar Unicode incrementabile, saltando surrogate e troncando il suffisso. Se il suffisso contiene solo U+10FFFF, risalire; se non esiste successore omettere upper bound. Stringa vuota significa ricerca senza filtro, sempre paginata. Per UTF-8 valido l'ordine lessicografico BINARY segue quello degli scalar.
6. Eseguire `name_key >= lower AND name_key < upper`, con BINARY esplicito e lo stesso ordinamento del cursore. Non combinare una query LIKE con assunzioni non provate sulla collation.
7. Implementare debounce della ricerca, cancellazione logica tramite generation e limite risultati. Per parole/sottostringhe future progettare un indice dedicato; non promettere che FTS5 standard risolva qualunque substring.
8. Breadcrumb tramite parent lookup con limite profondità e rilevamento ciclo; cache invalidata quando si sposta/rinomina un antenato.

**Verifica:** paginare nomi identici nella chiave ove ammessi in cartelle diverse, caratteri Unicode, cartella da 100 mila elementi, ricerca vuota e U+10FFFF. Mutazioni durante navigazione causano refresh coerente. EXPLAIN deve mostrare accesso indicizzato per le query principali.

## Passo 9 — intenzioni, outbox e stati persistenti

**File:** `app/src/operations.rs`, `catalog/src/outbox.rs`.

Distinguere lo stato dell'intenzione, il trasferimento dei dati e l'invio dell'evento. Una sola enum generica uploading/complete non basta a riconoscere il punto del crash.

| Stato operazione | Significato | Ripartenza |
| --- | --- | --- |
| queued | Intenzione salvata, nessun effetto remoto richiesto | Rivalidare e preparare |
| preparing | Copia/hash in corso | Verificare staging o ricominciare la copia |
| data_sending | Documento dati inviato/in invio | Riagganciarsi a TDLib e riconciliare marker |
| data_unknown | Esito dati incerto | Cercare conferma; nessun commit finché manca riferimento finale |
| ready_to_commit | Dati pronti o comando solo metadati | Rivalidare e assegnare evento |
| event_sending | Byte evento immutabili persistiti e invio iniziato | Attendere o riconciliare |
| event_unknown | Esito evento incerto | Bloccare committer, cercare stesso event hash |
| retry_wait | Errore transitorio noto | Riprendere fase salvata dopo not_before |
| complete | Evento applicato e stato confermato | Nessun reinvio |
| failed | Errore terminale/precondizione fallita | Intervento o nuova operazione |
| cancelled | Nessun evento confermato; possibili dati orfani | Conservare audit, niente cancellazione remota automatica |

1. UI invia un comando; app assegna operation_id e salva intenzione prima di comunicare accettazione.
2. Memorizzare payload dell'intenzione separatamente dai byte dell'evento. Una precondizione può cambiare prima dell'assegnazione seq, mai dopo un invio ambiguo.
3. Il committer tratta un solo outbox event alla volta. Metadata-only segue lo stesso protocollo degli upload.
4. Persistenza del progresso a intervalli ragionevoli, non una transazione per pacchetto di rete. I contatori UI possono essere più frequenti dei flush sul DB.
5. Un retry mantiene operation_id; l'utente che modifica l'intenzione dopo fallimento genera una nuova operazione.
6. In presenza di altre intenzioni locali dipendenti, memorizzare dipendenze e revisioni richieste. Non applicare automaticamente una rename alla revisione sbagliata dopo una move.

**Verifica:** crash dopo ogni transizione, DB riaperto e stesso prossimo passo determinato. Le intenzioni pendenti non entrano nei checkpoint.

## Passo 10 — definire il formato remoto v1

**File:** `protocol/src/{wire,limits,hashing}.rs` e fixture JSON. Il formato deve essere fissato prima dell'uso reale.

### Tipi di messaggi

| Tipo | Documento | Caption suggerita |
| --- | --- | --- |
| Bootstrap | JSON con vault/root/writer/policy | GV1 BOOTSTRAP vault=<uuid> |
| Dati | Byte originali inviati come documento | GV1 DATA vault=<uuid> op=<uuid> blob=<uuid> |
| Evento | Documento UTF-8 JSON immutabile | GV1 EVENT vault=<uuid> op=<uuid> seq=<n> |
| Parte checkpoint | JSONL streaming | GV1 CHECKPOINT_PART vault=<uuid> cp=<uuid> part=<n> |
| Root checkpoint | JSON con riferimenti/hash delle parti | GV1 CHECKPOINT vault=<uuid> cp=<uuid> |

Le caption sono indizi di discovery: leggere e validare il documento prima di considerarlo protocollo valido. Un messaggio senza marker resta esterno. Un marker con contenuto invalido resta in diagnostica e non modifica il catalogo. Un messaggio esterno non va importato o cancellato automaticamente.

### Bootstrap

Contiene protocol_version=1, vault_id, root_node_id, writer_id, normalization_version=1, created_at e le policy necessarie al replay. Il bootstrap è unico per vault. Salvare i byte esatti e definire `genesis_hash = SHA256(bootstrap_bytes)`, `head_seq=0`, `head_hash=genesis_hash`. Duplicati identici sono ammessi; bootstrap diversi con lo stesso vault_id sono conflitto. Due vault diversi nello stesso canale richiedono selezione esplicita e impediscono inizializzazione automatica.

### Evento illustrativo

UUID, hash e riferimenti sottostanti sono esempi, non fixture eseguibili validate.

```json
{
  "protocol_version": 1,
  "vault_id": "11111111-1111-4111-8111-111111111111",
  "writer_id": "22222222-2222-4222-8222-222222222222",
  "seq": 1,
  "event_id": "33333333-3333-4333-8333-333333333333",
  "operation_id": "44444444-4444-4444-8444-444444444444",
  "prev_event_hash": "<sha256-bootstrap-o-evento-precedente>",
  "kind": "file_create",
  "payload": {
    "node_id": "55555555-5555-4555-8555-555555555555",
    "parent_id": "66666666-6666-4666-8666-666666666666",
    "name": "tesi.pdf",
    "version_id": "77777777-7777-4777-8777-777777777777",
    "blob_id": "88888888-8888-4888-8888-888888888888",
    "size": 12345,
    "sha256": "<64-cifre-hex>",
    "remote": { "chat_id": "-1001234567890", "message_id": "1048576" }
  }
}
```

Regole wire:

1. UUID testuali canonici; chat_id/message_id e altri ID Telegram come stringhe decimali, convertiti con controllo nell'adattatore. Seq/revision/size sono interi limitati al range non negativo INTEGER SQLite supportato, mai float.
2. `event_hash = SHA256(event_bytes)` dei byte originali completi, senza campo hash autoreferenziale. Non riformattare o ri-serializzare durante la verifica. Il campo prev_event_hash lega all'evento precedente.
3. Creare i byte una sola volta e conservarli nell'outbox. Due serializzazioni semanticamente uguali ma diverse nei byte sono eventi diversi: i retry riusano gli stessi byte.
4. Date UTC sono informative; ordine autorevole = seq + catena, non timestamp. Il writer_id identifica il writer autorizzato, non è una firma digitale.
5. Limite iniziale evento/bootstrap/root: 1 MiB; stringhe/array e profondità con budget. Campi inattesi o duplicati nel JSON v1 sono rifiutati dal parser rigoroso; una nuova semantica richiede protocol_version nuova.
6. Eventi sconosciuti o versione superiore: conservare osservazione, fermare replay prima di quell'evento e aprire in sola lettura. Non saltarli.

### Mutazioni da implementare

| kind | Payload/precondizioni | Effetto |
| --- | --- | --- |
| dir_create | node_id nuovo, parent attivo, nome disponibile | Crea directory revision=1 |
| file_create | nuovi node/version, blob/hash/size/remote oppure blob già presente | Crea file e versione corrente |
| node_rename | node_id, expected_revision, nuovo nome | Aggiorna nome/key e revision+1 |
| node_move | node_id, expected_revision, nuovo parent attivo | Controlla ciclo/profondità/unicità; revision+1 |
| file_version_add | node_id, expected_revision, nuovo version_id e blob | Preserva vecchia versione, cambia corrente; revision+1 |
| node_trash | node_id, expected_revision, batch figli richiesto per directory | Soft delete; revision+1 |
| node_restore | node_id, expected_revision, parent e nome finali | Richiede parent attivo e unicità; revision+1 |

La v1 sposta nel cestino directory solo dopo aver marcato i discendenti dal basso in alto tramite job persistente; il ripristino procede dall'alto in basso. Il reducer rifiuta node_trash su directory con figli ancora attivi. Uno stato intermedio è visibile e riprendibile, senza fingere atomicità di una cartella enorme. Per un ripristino con collisione richiedere un nome nuovo o un'altra cartella. Non riutilizzare il nodo root per una voce del cestino.

## Passo 11 — implementare reducer e commit seriale

**File:** `protocol/src/reducer.rs`, `app/src/committer.rs`, `catalog/src/apply.rs`.

1. Validare envelope, vault/writer, lunghezze, hash, seq attesa e previous hash prima della mutazione.
2. Consultare applied_events per seq/event_id/operation_id. Se la stessa identità ha stesso hash, restituire AlreadyApplied senza cambiare stato. Se l'hash differisce, segnalare Conflict.
3. Per evento nuovo richiedere seq=head+1. Se arriva più avanti, conservarlo come candidato e cercare il gap; non incrementare head per farlo passare.
4. Applicare regole del dominio contro lo stato corrente. Il reducer produce mutazioni tipizzate; il backend catalog le esegue in transazione.
5. Nella stessa transazione: modificare nodi/versioni/blob, inserire applied_events, aggiornare head e marcare l'operazione complete quando presente localmente.
6. Solo dopo COMMIT notificare la UI e abilitare l'evento successivo.
7. Il committer sceglie un'operazione ready, la rivalida e assegna seq/hash/bytes in transazione. Non riserva seq all'inizio dell'upload: un upload lento non deve creare un buco nella catena.
8. Quando l'evento è stato persistito nell'outbox, ogni retry mantiene seq/event_id/hash/bytes. Errori definitivi di invio possono consentire il retry identico dopo riparazione dei permessi; non liberare la sequenza se non si è provata l'assenza di effetti remoti.
9. Comandi metadata-only usano esattamente lo stesso percorso, senza documento dati preliminare.
10. Con un fork il catalogo può continuare a essere letto all'ultima head valida; nessuna fusione automatica v1.

**Verifica:** replay due volte delle stesse fixture equivale a replay una volta; evento seq+2 prima di seq+1 attende; same operation_id con bytes diversi blocca; rollback lascia sia head sia nodi invariati.

## Passo 12 — fake backend e fault injection

**File:** `app/tests/fake_remote.rs`, `protocol/tests/replay.rs`.

1. Definire una porta remota ad alto livello con send_document, fetch_message, history_page, download_document, observe_updates e cancel. Separare avvio richiesta da conferma dell'effetto remoto.
2. Il fake conserva messaggi e invii pendenti. Permettere: risposta persa, conferma prima della risposta, conferma dopo timeout, messaggi duplicati, cancellazione, errore permessi, attesa server e ordine history inverso.
3. Rendere il clock/backoff iniettabile; i test avanzano il tempo senza sleep reali.
4. Prevedere failpoint dopo staging, prima/dopo send, dopo conferma remota, prima/dopo COMMIT locale e durante checkpoint.
5. Eseguire un'operazione, interrompere a ogni failpoint, riaprire DB e fake persistente, poi verificare stato recuperato.
6. Confrontare cataloghi semanticamente: ordinare entità per ID, escludere cache/progresso/osservazioni locali e confrontare nodi, versioni, blob, riferimenti e head.

**Uscita M3:** niente duplicazione logica dopo crash, lacune non ignorate, payload in conflitto rilevati. Il fake verifica la logica dell'app ma non sostituisce M1 e i test reali del lifecycle TDLib.

## Passo 13 — staging, hashing e deduplicazione

**File:** `app/src/transfers/{staging,hash,dedup}.rs`.

1. Prima di accettare un job verificare esistenza, file regolare, dimensione e budget. Non seguire reparse point implicitamente.
2. Copiare in staging con nome generato dall'ID operazione e suffisso .part; buffer iniziale 1 MiB. Calcolare SHA-256 sui byte copiati, senza leggerli tutti in RAM.
3. Rilevare dimensione/metadati prima e dopo. Se cambiano, fallire SourceChanged e conservare diagnostica. Su Windows valutare apertura con condivisione che impedisca scritture durante la copia; se non ottenibile, spiegare che il file deve essere chiuso o fornito come snapshot dall'utente.
4. Flush/sync, chiudere e rinominare staging come pronto. Persistenza del record pronto solo dopo pubblicazione del file. Orfani dopo crash vengono associati al job o rimossi soltanto se non referenziati.
5. Cercare `(vault_id,sha256,size)`. Un blob uguale con documento accessibile evita upload nuovo; l'evento crea un nuovo nodo/versione riferito al blob esistente.
6. Se il blob esiste ma tutti i riferimenti sono mancanti/inaccessibili, non considerarlo disponibile: fermare il riuso o avviare un percorso di riparazione esplicito. Nella v1 semplice marcare operazione failed con possibilità di ricaricare dopo riconciliazione; non inventare un secondo blob con la stessa chiave unica.
7. Upload concorrenti con hash uguale condividono un solo trasferimento tramite registro in-flight; il secondo job attende conferma o errore del primo. La decisione finale si rivalida nel committer.
8. I byte staged sono immutabili finché TDLib e ogni retry li possono richiedere. Non cancellarli alla prima chiamata sendMessage.

**Verifica:** file grande con RAM limitata, sorgente modificato, disco pieno, duplicati concorrenti, blob mancante e crash fra rename staging e aggiornamento DB.

## Passo 14 — upload dati e commit del file

**File:** `app/src/transfers/upload.rs`, `telegram/src/documents.rs`.

1. Da staging pronto costruire inputMessageDocument della build TDLib scelta, con marker vault/op/blob. Non usare invio foto/video che potrebbe trasformare i byte.
2. Persistire intenzione di invio prima della chiamata. Associare il messaggio temporaneo restituito all'operazione, senza trattarlo come remote locator definitivo.
3. Osservare avanzamento file e conferma messaggio separatamente. Persistire il messaggio finale nella fase data-confirmed.
4. Preparare l'evento file_create/file_version_add includendo hash/size e riferimento finale. Se nel frattempo parent/nome/revisione non sono validi, fermare l'operazione prima di assegnare seq; i dati già caricati restano orfani tracciati.
5. Lasciare che il committer assegni seq e invii il documento evento. Solo l'applicazione confermata dell'evento rende il file parte del catalogo autorevole.
6. Se send o conferma sono ambigui, passare data_unknown/event_unknown. Cercare il marker nelle osservazioni e, se necessario, scansionare la history recente o completa; una ricerca Telegram vuota non prova che il messaggio non esista.
7. Un eventuale reinvio dati può produrre più documenti identici: registrarli come copie fisiche dello stesso blob. Una sola mutazione logica viene committata.
8. Se l'invio evento deve essere ripetuto, inviare gli stessi byte. Il reducer sopprime i duplicati identici; due messaggi fisici non producono due versioni.
9. Pulire staging solo quando non serve più a TDLib o a un retry, e quando l'operazione è complete/abbandonata secondo retention. Mai cancellare automaticamente i documenti orfani dal canale nella v1.

**Verifica:** chiudere l'app dopo upload dati, dopo invio evento e dopo conferma evento ma prima di COMMIT SQLite. In tutti i casi esiste al massimo un nuovo nodo logico e nessuno stato confermato senza riferimento dati.

## Passo 15 — scheduler, retry e cancellazione

**File:** `app/src/transfers/{scheduler,retry,cancel}.rs`.

1. Caricare job pronti da DB in una BinaryHeap. Chiave deterministica: priorità, tempo di creazione, ID; fare attenzione all'ordinamento max-heap Rust.
2. Concorrenza limitata con semafori; limiti distinti per staging/hashing, upload e download. Non avviare migliaia di task che tengono ciascuno un file aperto.
3. Persistire not_before e tentativi; Timer/Notify attendono prossimo lavoro senza busy loop. Ricostruire heap dal DB al riavvio.
4. Errore rete transitorio: backoff esponenziale con jitter e tetto configurabile. Attesa Telegram esplicita: non riprovare prima della scadenza del servizio. Separare la gestione già effettuata da TDLib da quella che spetta all'app, evitando doppi retry dello stesso invio pendente.
5. Errori parametri/permesso/hash sono terminali fino a modifica delle condizioni; niente retry infinito.
6. Cancel prima dell'evento: fermare lavoro cancellabile, marcare intenzione e conservare audit degli eventuali dati remoti.
7. Cancel durante invio evento ambiguo: non dichiarare cancellazione conclusa. Prima riconciliare; se il commit è avvenuto, mostrare completato e offrire il cestino come operazione successiva.
8. Dopo complete, cancel non annulla la history. Una modifica inversa è un nuovo evento, con nuove precondizioni.
9. Coalescere progresso UI per operation_id circa ogni 100 ms; persistere ogni secondo/cambio fase come default da profilare.

**Verifica:** nessun retry anticipato, priorità stabile, cancellazione ripetuta idempotente, shutdown con coda piena e assenza di starvation dei job normali.

## Passo 16 — download, cache e apertura esterna

**File:** `app/src/transfers/download.rs`, `app/src/cache.rs`, `platform/src/open.rs`.

1. Dal nodo risolvere versione/blob, poi un remote_object accessibile. Rileggere il messaggio per aggiornare il riferimento TDLib invece di fidarsi per sempre di un file_id salvato.
2. Chiedere download a TDLib. Valutare il percorso gestito dalla libreria come sorgente temporanea; non esporlo direttamente come copia verificata dell'app.
3. Copiare/streammare in cache staging del vault, verificare size e SHA-256; on mismatch mettere in quarantena, marcare errore e non aprire il file.
4. Pubblicare il blob verificato con nome interno derivato dall'ID/hash e aggiornare cache_entries. La cache non usa il nome originale come percorso autorevole.
5. Per export, creare un temporaneo esclusivo nella directory destinazione, copiarvi i byte verificati, flush e rinominare. Policy v1: non sovrascrivere senza scelta esplicita; opzioni skip/rinomina/sostituisci. Su Windows usare le API appropriate per sostituzione atomica ove disponibile e gestire file bloccati.
6. Per aprire, generare una copia nominata in open-copies, separata dal blob immutabile, e invocare l'associazione di sistema con API/argomenti strutturati, mai costruendo una command line shell da nomi remoti.
7. Mantenere lease/pin sui file usati da trasferimenti o esportazioni. Per app esterne il processo potrebbe non restare osservabile: conservare open-copies con retention prudente e cleanup separato, senza evincere file potenzialmente in uso.
8. LRU in byte: selezionare entry verificate meno recenti, senza pin/lease, finché si rispetta budget. Aggiornare last_access a batch; reconciler ripara differenze DB/disco dopo crash.
9. Impostare anche il limite cache TDLib tramite i metodi supportati dalla build, senza cancellare file coinvolti in trasferimenti. Mostrare l'uso aggregato del disco.

**Verifica:** cache corrotta non aperta; download interrotto non diventa completo; file destinazione bloccato non perso; offline apre solo copie disponibili; due richieste dello stesso blob condividono il download.

## Passo 17 — rinomina, spostamento, cestino e ripristino

**File:** `app/src/usecases/{rename,move,trash,restore}.rs`.

1. Ogni comando salva un'intenzione con revisione attesa. Validazione immediata per feedback UI e validazione definitiva prima dell'evento.
2. Rename modifica name/name_key/revision; move modifica parent/revision dopo ciclo e profondità. Nessun aggiornamento del documento dati.
3. Invalidare pagine sorgente/destinazione, ricerca e breadcrumb derivati. Non invalidare tutta la cache dei contenuti.
4. Per cestino file impostare deleted_at e revisione attraverso evento, conservando versione/blob.
5. Per directory, costruire un job post-order persistente. Marcare i discendenti prima del parent così le query attive non restituiscono figli di un parent già cestinato. Rendere visibile lo stato parziale del job. Bloccare nel core modifiche concorrenti sul sottoalbero coinvolto tramite un lease di job persistente; al riavvio recuperare il lease prima di accettare nuove intenzioni. Il reducer controlla comunque che una directory non abbia figli attivi prima di cestinarla, anche se arriva un evento esterno. Se una modifica esterna invalida il piano del job, fermarlo e rivalidare, senza saltare elementi.
6. Restore directory in pre-order. Conservare l'elenco dei nodi spostati dal job per non ripristinare file cestinati in precedenza da altre operazioni.
7. Su collisione non ripristinare silenziosamente con overwrite; chiedere un nome/cartella oppure applicare una policy batch scelta dall'utente.
8. Non implementare svuotamento remoto del cestino nella v1. Eliminare un nodo dal catalogo senza rispettare versioni e checkpoint renderebbe insicura la futura garbage collection.

**Verifica:** spostamento di 100 mila discendenti non riscrive i loro percorsi; il controllo della profondità può comunque visitarli. Tentativo di ciclo respinto; job cestino interrotto riparte senza ricestinarne due volte gli elementi; restore mantiene esclusi i vecchi elementi già cestinati.

## Passo 18 — importazione/esportazione di directory

**File:** `app/src/jobs/{import,export,paths}.rs`.

1. Import: enumerare directory incrementalmente; non accumulare l'intera scansione in un Vec. Persistire job_items e parent mapping in batch limitati.
2. Non seguire symlink/reparse point nella v1; registrare skip con motivo. Gestire permesso negato, file sparito e modifica durante scansione.
3. Creare directory logiche padre prima dei figli; gli upload dei file diventano eleggibili dopo il commit del parent. Non serializzare tutti i byte su un solo task per mantenere quest'ordine.
4. Evitare duplicati dopo crash del walker: chiave stabile dell'item nel manifest del job e operation_id associato. Una nuova scansione di una directory cambiata è una nuova esecuzione, non una falsa continuazione identica.
5. Export: catturare un elenco coerente di node/version riferito a una head. Per grandi cataloghi usare backup API verso un database temporaneo, poi generare il manifest streaming da quella copia e chiudere le transazioni prima della lunga rete. Non trattenere una transazione sul catalogo vivo durante la scansione/rete, evitando crescita incontrollata del WAL.
6. Calcolare percorsi relativi solo da nomi validati; mappare caratteri/nome device Windows, punti/spazi finali e collisioni case-insensitive con una policy deterministica. Conservare un mapping/report per i nomi modificati.
7. Prevenire traversal e escape dalla destinazione. Non affidarsi solo a StartsWith testuale: controllare componenti, boundary, path normalizzato e reparse point dei parent. Creare file in modo esclusivo; non seguire link introdotti in cartelle condivise quando le API consentono il controllo.
8. Predisporre supporto percorsi lunghi o riportare un errore per singolo file, mantenendo il resto del job. Mai troncare un nome silenziosamente fino a sovrascrivere un altro elemento.
9. Summary persistente con completati, saltati, falliti e annullati. Cancel del job padre propaga ai figli non confermati; quelli già committati restano nell'archivio.

**Uscita M4:** una directory mista può essere importata, scaricata e confrontata per byte; errori parziali sono visibili e riprendibili.

## Passo 19 — scansione history e osservazioni remote

**File:** `app/src/recovery/{history,discovery}.rs`.

1. Catturare il messaggio più recente come upper bound della scansione. Nuovi update vengono registrati per il catch-up successivo.
2. Paginare getChatHistory con from_message_id, offset e limit validi per la build. I messaggi arrivano in ordine decrescente; il limite massimo documentato è 100 e una pagina può essere più corta: [getChatHistory](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1get_chat_history.html).
3. Deduplicare gli overlap per chat/message ID. Usare il più vecchio ricevuto come cursore successivo, tenendo conto dell'inclusività dell'API. Non fermarsi solo perché una pagina ha meno di limit elementi.
4. Terminare quando l'API indica storia esaurita secondo il comportamento verificato nello spike. Se si riceve soltanto l'elemento sovrapposto senza avanzamento, trattare il caso come no-progress da ritentare/diagnosticare, non come scansione riuscita.
5. Salvare osservazioni e nuovo cursore nella stessa transazione. Un crash non deve far saltare una pagina.
6. Prima leggere marker e metadati documento. Scaricare solo documenti protocollo entro limiti; i documenti dati non vanno scaricati tutti per ricostruire le cartelle.
7. Gli eventi si applicano in ordine seq, non nell'ordine inverso della history. Conservare candidati indicizzati sul DB per non caricare l'intera storia in RAM.
8. Una ricerca Telegram può accelerare la discovery ma non sostituisce la scansione completa di fallback. Non promettere ricerca arbitraria per operation_id senza verificarne copertura e semantica.
9. Documenti esterni vanno in Da organizzare come osservazioni, senza creare subito file nel catalogo confermato. L'azione importazione esplicita calcola l'hash tramite download e genera un normale evento.

**Verifica:** pagine corte, duplicate, history che cresce durante scansione, cursore crashato, documenti esterni e marker falsi non producono salti o mutazioni indebite.

## Passo 20 — checkpoint streaming e restore pulito

**File:** `app/src/recovery/{checkpoint,restore}.rs`.

### Creazione

1. Acquisire uno snapshot SQLite coerente a `(seq,head_hash)`, preferibilmente tramite backup API verso un DB temporaneo per non mantenere a lungo una transazione lettore sul catalogo vivo.
2. Esportare JSONL ordinato per tipo/ID: header, nodi inclusi cestinati, versioni conservate, blob referenziati, remote_objects e registro applied_events necessario per identificare duplicati. La presenza del registro aumenta dimensioni: accettarlo nella v1 e misurarlo prima di compattare.
3. Non esportare outbox, staging path, cache, sessioni o intenzioni locali. Lo snapshot è solo stato confermato.
4. Dividere in parti con limite iniziale 16 MiB e massimo record/linea. Calcolare hash e lunghezza di ogni parte sui byte esatti. Usare streaming senza costruire un JSON enorme in RAM. Per restore fissare budget configurabili anche per numero di parti, totale byte/record e spazio temporaneo: ogni parte singolarmente piccola non impedisce un archivio aggregato eccessivo. Il limite di 1 MiB dei documenti evento/root non si applica alle parti da 16 MiB.
5. Caricare tutte le parti e attendere conferma finale dei messaggi. Creare per ultimo root JSON con checkpoint_id, vault_id, checkpoint_version, seq/head_hash, riferimenti ordinati, size/hash, conteggi e genesis_hash.
6. Salvare root confermata come checkpoint valido. Pin opzionale come acceleratore, mai unico riferimento recuperabile.
7. Trigger iniziale proposto: 500 eventi o 24 ore con modifiche, oppure comando manuale; configurabile dopo misurazioni. Nessuna eliminazione di eventi o checkpoint precedenti nella v1.

### Ripristino

1. Aprire una directory di restore separata, con il writer originale fermo; autenticarsi senza modificare il canale.
2. Scansionare bootstrap/candidati e verificare identità vault. Se non c'è bootstrap valido, non inventare root/head.
3. Provare il checkpoint completo più avanzato; verificare root, parti, lunghezze, hash, conteggi, FK, assenza cicli, normalizzazione e head. Confrontare il registro eventi del checkpoint con tutti i candidati osservati, anche pre-checkpoint: stessa seq/event_id/operation_id con hash diverso significa fork, non duplicato da ignorare. Controllare continuità della catena del registro dal genesis alla head. Un hash valida i byte, non prova che tutte le referenze remote esistano ancora.
4. Un candidato incompleto/corrotto non sostituisce un checkpoint precedente valido. Applicare fallback; senza checkpoint fare replay dal bootstrap.
5. Popolare un DB temporaneo e applicare eventi seq successivi fino alla head coerente conosciuta, deduplicando tramite il registro già ripristinato.
6. In caso di gap cercare i candidati mancanti nella history completa. Se resta un gap, fermare la ricostruzione a una testa valida, produrre report e sola lettura.
7. Eseguire integrity_check/foreign_key_check e confronto delle invarianti. Chiudere le connessioni, gestire WAL con le API appropriate, conservare backup del catalogo precedente e pubblicare il nuovo catalogo. Non sostituire un file SQLite mentre è ancora aperto.
8. Effettuare catch-up oltre upper bound e controllo delle referenze remote, anche lazy per blob. Non scaricare tutti i contenuti per dichiarare completata la ricostruzione dei metadati; distinguere i due risultati nel report.
9. Aprire inizialmente in sola lettura. Prima di riabilitare scrittura verificare ultima head, writer_id e dichiarazione operativa di spegnimento dell'altro PC; il protocollo v1 non può garantire un lock distribuito.

**Verifica:** cancellare solo la directory dati di una copia di test, non quella originale; recuperare da remoto e confrontare il catalogo semantico. Provare checkpoint con parte assente, hash errato, evento duplicato pre-checkpoint e gap post-checkpoint.

## Passo 21 — riconciliazione e modifiche esterne

**File:** `app/src/recovery/reconcile.rs`.

1. All'avvio riaprire intenzioni/outbox e interrogare TDLib per invii pendenti, messaggi noti e marker osservati.
2. Evento remoto confermato ma non applicato localmente: validarlo e applicarlo, completando la stessa operation_id.
3. Dati presenti ma evento assente: mantenere ready_to_commit se l'intenzione è ancora valida. Evento presente senza dati accessibili: applicare struttura soltanto se valido, ma marcare contenuto missing/inaccessible.
4. Evento dall'esito incerto non ritrovato subito: conservare ambiguità, ampliare scansione e consentire reinvio degli stessi byte secondo la policy di recupero. Nessuna assegnazione di seq successiva nel frattempo.
5. Gestire updateDeleteMessages usando is_permanent/from_cache. Una rimozione dalla cache non elimina il riferimento remoto; una cancellazione permanente marca il relativo oggetto missing. Errori di accesso indicano inaccessible/unknown finché non è confermato altro.
6. Un evento modificato esternamente con stesso ID ma hash differente produce conflitto. Un documento dati alterato viene scoperto da hash in lettura. Non riscrivere in silenzio l'hash autorevole.
7. Su perdita permessi sospendere scritture, conservare coda e catalogo; la UI distingue archivio non raggiungibile da archivio vuoto.
8. Fare un controllo history incrementale al reconnect e una scansione completa su richiesta/restore. Gli update non bastano come unica prova se l'app è stata offline o il database TDLib è nuovo.
9. Produrre report con head valida, gap/conflitti, file mancanti, intenzioni pendenti e dati orfani osservati. Non cancellare fisicamente messaggi dal report v1.

**Uscita M5:** recupero locale e remoto hanno lo stesso significato di commit; il database del primo PC non è l'unica copia della struttura.

## Passo 22 — costruire il ponte tra core e GUI

**File:** `desktop/src/{app,bridge,viewmodel}.rs`.

1. Main thread esegue eframe; runtime Tokio separato per app. Nessun block_on, query SQL o hash dentro update() della UI.
2. Comandi UI con command_id; esito accettazione distinto da esito commit. Canale bounded e try_send con stato occupato, evitando che il click blocchi il frame.
3. Snapshot leggeri per lista/trasferimenti e segnali di invalidazione. Il core può unire aggiornamenti progresso; la UI può richiedere un refresh completo quando perde una notifica.
4. Ogni query ha view_generation: cambio cartella/ricerca incrementa generation, una risposta vecchia non rimpiazza la vista nuova.
5. Chiamare request_repaint quando arrivano dati o durante interazioni; non forzare repaint continuo quando idle senza motivo.
6. ViewModel contiene selezione per NodeId, pagina corrente, breadcrumb, filtri e operazioni pendenti. Non duplica l'intero catalogo.
7. Chiudere la finestra avvia shutdown coordinato: sospendere nuovi job, salvare stati, chiudere TDLib senza logout, chiudere DB. Deadline e ripartenza devono consentire anche chiusura forzata.

**Verifica:** cambiare rapidamente cartella/ricerca durante download non mostra risultati della richiesta precedente; una coda piena non blocca input o repaint.

## Passo 23 — implementare le viste dell'explorer

**File:** `desktop/src/views/{auth,sidebar,breadcrumb,files,search,transfers,trash,diagnostics}.rs`.

1. Auth: presentare lo stato richiesto dal core; input password/code mascherato, ripulito dopo invio, senza log.
2. Sidebar: espansione lazy, cache dei figli e indicazione caricamento. Non costruire ricorsivamente l'albero completo a ogni frame.
3. Tabella: usare API virtualizzata egui_extras della versione fissata. Renderizzare righe caricate e prevedere pagina successiva/pre-fetch limitato; non allocare milioni di righe per simulare lo scroll infinito.
4. Colonne MVP: nome, tipo, dimensione e disponibilità. Ordinamento per nome iniziale. Aggiungere sort per dimensione/data solo insieme alla query/indice appropriato, non ordinando un'unica pagina come se fosse l'intera cartella.
5. Selezione singola/multipla, Ctrl e Shift con semantica definita entro la pagina/vista caricata. Select all v1 seleziona gli elementi caricati e lo dichiara; la selezione totale su milioni di righe richiede un modello filtro+eccezioni da progettare dopo.
6. Breadcrumb navigabile e ricerca con scope esplicito archivio/cartella. Stato senza risultati distinto da caricamento ed errore.
7. Pannello trasferimenti: fase, byte, errore breve, retry/cancel; senza confondere dati inviati con commit completato.
8. Cestino con restore e gestione collisioni; nessun pulsante che prometta spazio remoto recuperato nella v1.
9. Diagnostica: read_only_reason, sync/head, recupero e report. I dettagli di protocollo non devono invadere le normali finestre di rinomina/upload.
10. Curare focus tastiera, contrasto, dimensioni testo/DPI e accessibilità osservata nella build egui adottata. Lo spike deve validare le esigenze prima di impegnarsi su tutte le schermate.

**Verifica:** folder da 100 mila elementi scorre senza caricarli tutti; selezione resta ancorata agli ID; errori non sono comunicati soltanto da un colore.

## Passo 24 — collegare le azioni utente

1. Doppio click directory naviga; doppio click file avvia download/verifica/open-copy.
2. F2 rinomina; Canc sposta nel cestino; Ctrl+C/Ctrl+V nella v1 possono restare non implementati se manca una semantica completa di copia. Non simulare un taglia/incolla distruttivo.
3. Drag-and-drop dal filesystem crea job import verso la cartella identificata al momento del drop; il cambio successivo di vista non cambia il target del job.
4. Drag-and-drop interno crea move con ID/revisioni e validazione ciclo. Non permettere una move su target non caricabile/non valido.
5. Nuova cartella e rename mostrano immediatamente errori di nome; conflitti emersi al commit riportano l'operazione pendente in errore, senza fingere successo.
6. Export propone destinazione e policy collisioni. Batch mostrano summary e risultati parziali.
7. Stato offline disabilita commit immediato e mostra intenzioni locali come pendenti, separate dal catalogo confermato.
8. Eseguire il percorso completo: login -> canale -> nuova cartella -> import -> riavvio -> ricerca -> apri -> move/rename -> cestino -> restore -> export -> recovery in directory dati nuova.

**Uscita M6:** tutte le azioni della release hanno un percorso comprensibile e sono collegate al core verificato; nessun pulsante finge una funzione non disponibile.

## Passo 25 — matrice di verifica obbligatoria

**Produrre:** test automatici appropriati e `docs/VALIDATION.md` con evidenze reali.

| Caso | Stimolo | Risultato atteso |
| --- | --- | --- |
| Nome/ciclo | Collisione Unicode, move in discendente | Rifiuto senza modifica della head |
| Crash prima send | Intent salvato, processo terminato | Ripartenza dalla stessa operazione |
| Crash dopo dati | Documento presente, nessun evento | Nodo non ancora confermato; ripresa commit |
| Conferma persa | Evento presente, risposta non ricevuta | Riconciliazione, una mutazione logica |
| Crash dopo conferma | Remoto confermato, SQLite non aggiornato | Replay completa la medesima operazione |
| Duplicato | Stessi event_id e bytes due volte | AlreadyApplied |
| Fork | Stessa seq o operation_id, hash diverso | Sola lettura e report |
| Gap | Manca evento intermedio | Stop alla testa valida, nessun salto |
| Versione nuova | protocol_version sconosciuta | Sola lettura prima dell'evento |
| File corrotto | Byte download alterati | Hash mismatch, nessuna apertura |
| Delete cache | update from_cache | Nessuna cancellazione logica |
| Delete remoto | Documento cancellato permanentemente | Nodo conservato, contenuto missing |
| Disco pieno | Staging/cache senza budget | Errore riprendibile, nessun complete falso |
| File mutato | Sorgente cambiato durante copia | SourceChanged o limite documentato del metodo snapshot |
| Permessi revocati | Canale non più scrivibile | Coda conservata e scrittura sospesa |
| Restore | DB vuoto e sessione nuova | Stesso catalogo semantico e head |
| Checkpoint incompleto | Parte assente/corrotta | Fallback valido o replay dal bootstrap |
| Offline | Nessuna rete, cache parziale | Metadati consultabili, apertura solo dei file presenti |
| Due processi locali | Secondo avvio writer | Lock impedisce doppia scrittura |
| Parser ostile | Documento enorme, nesting, duplicate keys | Rifiuto entro budget, nessun panic |
| Export ostile | Traversal, device name, reparse point | Nessuna scrittura fuori destinazione |

Test reali opt-in con canale dedicato e fixture piccoli, medi, non comprimibili e prossimi al limite disponibile quando sostenibile. Non creare automaticamente volumi enormi su Telegram per benchmark. I test automatici offline devono essere ripetibili senza credenziali.

## Passo 26 — misurare e ottimizzare

**File:** `benchmarks/generate_catalog`, harness query/core e report risultati.

1. Generare dataset deterministico da seed con 10k, 100k e 1M nodi: distribuzione realistica, cartella da 100k figli, profondità 256 e nomi Unicode.
2. Registrare build release, hardware, versione SQLite/TDLib, dimensione DB/WAL, cache fredda/calda e parametri query.
3. Misurare p50/p95/p99 per elenco 200 righe, ricerca, breadcrumb, rename/move, replay e restore. Separare tempo SQL, conversione risultati e rendering.
4. EXPLAIN QUERY PLAN prima di ogni indice nuovo. Confermare costo di manutenzione e dimensione prima di conservarlo.
5. Misurare RSS totale e, se possibile, contributo TDLib; la UI deve mantenere solo cache limitata di pagine/antenati.
6. Per file grandi controllare RAM costante, spazio staging, doppia cache e tempo hash separato dalla rete.
7. Target iniziali del piano: query p95 <100 ms a caldo, frame tipico <16,7 ms, RSS obiettivo <400 MiB a 100k nodi. Registrare scostamenti e motivi, senza dichiararli soddisfatti sulla base di codice sintetico non eseguito.
8. Aggiungere FTS5, cache HashMap aggiuntive o indici per sort solo se le misure e i flussi reali li giustificano.

## Passo 27 — CI, packaging e aggiornamenti

**Produrre:** workflow GitHub Actions, build script e pacchetto Windows verificato.

1. CI offline: fmt check, clippy con warning trattati secondo policy, test domain/protocol/catalog/app con fake backend. Rendere i test che richiedono TDLib reale separati e opt-in.
2. Build Windows con toolchain fissata; preparare la DLL della build documentata e tutte le dipendenze runtime necessarie. Verificare licenze e notice nel pacchetto.
3. Non inserire api_hash personale, sessione, catalogo, file utente o log nel bundle/artefatti CI.
4. Installer scelto dopo verifica dipendenze native; fornire manifest DPI/percorsi lunghi appropriato. Testare installazione con utente standard e avvio senza toolchain sul PC.
5. Uninstall non elimina automaticamente directory dati/vault; la rimozione dei dati è un'opzione esplicita separata.
6. Prima di aggiornare schema fare backup; rifiutare downgrade incompatibile. Mantenere fixture protocollo v1 leggibili nelle versioni future.
7. Non implementare auto-update non autenticato. La prima release può usare distribuzione manuale con checksum e firma se disponibile; l'auto-update richiede gestione della fiducia e delle chiavi.

**Verifica:** pacchetto installato su ambiente pulito autentica, recupera e apre un file; nessuna dipendenza da file del checkout o segreti del developer.

## Passo 28 — documentazione utente e checklist di release

**Produrre:** `docs/USER_GUIDE.md`, `docs/RECOVERY.md`, `docs/VALIDATION.md`, CHANGELOG.

1. Documentare setup Telegram/API, scelta canale, assenza cifratura applicativa v1, budget disco e significato di stato confermato/pendente.
2. Scrivere procedure distinte: riavvio normale, invio ambiguo, catalogo perso, sessione persa, file cancellato da Telegram e writer trasferito su altro PC.
3. Spiegare che backup catalogo e checkpoint non sostituiscono un backup dei byte dei documenti. Usare backup API per DB vivo e testare restore della copia prodotta.
4. Spiegare che open-copy modificata non si sincronizza da sola e che i job batch possono terminare parzialmente.
5. Compilare VALIDATION con comandi, build, date, esiti, test non eseguiti e limiti noti; non copiare i target come se fossero risultati.
6. Prima della release: workspace pulito dai segreti; unit/integration passati; scenario reale completo passato; restore indipendente passato; installazione pulita passata; benchmark registrati; nessun difetto aperto che possa falsificare commit o perdere dati confermati.

**Uscita M7:** release reviewable con evidenze reali. La presenza dei presenti documenti da sola non soddisfa questa checklist.

## Passo 29 — come affrontare le estensioni

### A. File oltre il limite Telegram

1. Definire nuova versione del formato contenuto senza cambiare arbitrariamente i blob v1.
2. Spezzare in chunk applicativi configurabili sotto il limite dell'account; distinguere questi dalle parti interne MTProto.
3. Hash per parte, lunghezze/ordine e hash del file completo; pubblicare il manifest solo dopo tutte le conferme.
4. Persistenza bitmap/stato parti e download con ricomposizione su temporaneo. Un file logico diventa completo solo dopo verifica finale.
5. Provare parti mancanti, duplicate, ordine errato e retry; quantificare overhead messaggi. Nessun chunking a blocchi variabili senza prima bisogno misurato.

### B. Cifratura lato client

1. Definire threat model e recovery della chiave prima di caricare dati sensibili.
2. Usare primitive AEAD e librerie consolidate, con derivazione password appropriata; non progettare crittografia propria.
3. Cifrare anche manifest/eventi e nomi se si vuole riservatezza dei metadati. Definire ciò che resta visibile: dimensioni, frequenza, marker e account.
4. Separare hash plaintext/ciphertext e dedup; non introdurre cifratura convergente implicitamente.
5. Testare chiave errata, nonce/record corrotti, file grandi e restore su PC nuovo. Una chiave persa può rendere i dati irrecuperabili.

### C. Più dispositivi e versioni

1. Prima aggiungere secondo dispositivo read-only usando protocollo v1.
2. Per writer concorrenti ridisegnare autorità, conflitti e ordine: il lock di un file locale e un messaggio lease sul canale non forniscono fencing distribuito.
3. Scegliere esplicitamente coordinatore esterno, modello multiwriter con regole di merge o mantenere writer unico. CRDT non è una scorciatoia per risolvere tutti i conflitti dei file.
4. UI versioni richiede retention esplicita e gestione blob condivisi; garbage collection richiede prova di non-raggiungibilità da versioni/cestino/checkpoint ancora supportati.

### D. Unità Windows virtuale

1. Solo dopo stabilità di catalogo, cache e trasferimenti valutare integrazione filesystem Windows.
2. Definire semantica read/write/seek, placeholder, lock, rename atomico locale e errori di rete; il semplice elenco GUI non soddisfa questi contratti.
3. Misurare random read e cache, supportare upload di una nuova versione solo alla chiusura/commit previsto e verificare la compatibilità con applicazioni che scrivono file temporanei.

## Ordine suggerito dei cambi nel repository

Ogni riga è un incremento da implementare e verificare, non un commit già creato.

| Incremento | Contenuto | Evidenza minima |
| --- | --- | --- |
| 01 | Decisioni, workspace, toolchain, logging | Build offline e lock dati |
| 02 | FFI/receive e auth CLI | Login/riavvio reali |
| 03 | Spike file e history | Hash uguali e messaggio finale osservato |
| 04 | Dominio e normalizzazione | Invarianti con casi Unicode/ciclo |
| 05 | Schema/migrazioni/query | Integrazione SQLite e query plan |
| 06 | Protocollo/reducer/outbox | Replay idempotente, fork/gap |
| 07 | Fake remoto e crash | Failpoint suite |
| 08 | Staging/upload/commit | Un nodo dopo retry/crash |
| 09 | Download/cache/export | Integrità e policy percorsi |
| 10 | Cartelle/cestino/job batch | Ripresa e risultati parziali |
| 11 | History/checkpoint/restore | DB nuovo equivalente |
| 12 | UI bridge e explorer | Scenario end-to-end |
| 13 | Benchmark/hardening/installer | Report misurato e Windows pulito |
| 14 | Guida utente e release | Checklist completata con evidenze |

## Riferimenti operativi

La scelta architetturale è di GramVault; le pagine seguenti documentano le capacità delle dipendenze, non garantiscono la correttezza di questo protocollo applicativo.

- [TDLib getting started](https://core.telegram.org/tdlib/getting-started)
- [TDLib JSON API, proprietà dei dati e threading](https://core.telegram.org/tdlib/docs/td__json__client_8h.html)
- [Build generator](https://tdlib.github.io/td/build.html), [repository TDLib](https://github.com/tdlib/td)
- [sendMessage](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1send_message.html), [conferma invio](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1update_message_send_succeeded.html)
- [getChatHistory](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1get_chat_history.html), [delete update](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1update_delete_messages.html)
- [File e upload](https://core.telegram.org/api/files), [remoteFile](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1remote_file.html)
- [SQLite WAL](https://www.sqlite.org/wal.html), [backup API](https://www.sqlite.org/backup.html), [indici parziali](https://www.sqlite.org/partialindex.html), [query planner](https://www.sqlite.org/queryplanner.html)
- [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/), [Tokio sync](https://docs.rs/tokio/latest/tokio/sync/index.html)
- [egui](https://github.com/emilk/egui), [egui_extras TableBody](https://docs.rs/egui_extras/latest/egui_extras/struct.TableBody.html)
- [Ottenere API ID](https://core.telegram.org/api/obtaining_api_id), [termini Telegram](https://core.telegram.org/api/terms)
