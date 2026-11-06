# GramVault — piano architetturale e di sviluppo

Versione 2 — 5 novembre 2026. Documento di progetto: le funzionalità e le prestazioni indicate non sono ancora implementate o misurate.

Repository: [Mik1810/GramVault](https://github.com/Mik1810/GramVault). La baseline [ADR 0001](docs/decisions/0001-v1-scope.md) concretizza le decisioni M0; il [registro dipendenze](docs/DEPENDENCIES.md) distingue scelte, versioni da fissare e verifiche ancora richieste. Workspace e CLI diagnostica sono implementati; l'explorer desktop non è ancora disponibile. Avanzamento e verifiche effettive: [stato del progetto](docs/PROJECT_STATUS.md).

Leggere poi la [guida di implementazione passo per passo](docs/IMPLEMENTATION_GUIDE.md), che definisce moduli, schema, protocollo, algoritmi, test e criteri di completamento.

## 1. Prodotto e perimetro

GramVault è un'applicazione desktop Windows per organizzare file conservati in un canale Telegram privato dedicato. Il catalogo locale rende rapida la navigazione; Telegram conserva documenti e metadati per ricostruire l'organizzazione. Le cartelle sono virtuali, proprie di GramVault: nel canale rimane una sequenza di messaggi.

### Prima release

- Windows x64, un account personale, un canale/archivio attivo e un PC autorizzato a scrivere.
- Autenticazione tramite TDLib, eventuale 2FA, riavvio della sessione, logout e riconnessione.
- Selezione di un canale privato esistente in cui l'utente può pubblicare.
- Cartelle annidate, breadcrumb, tabella paginata e ricerca globale per prefisso del nome.
- Importazione di file e directory con scansione incrementale; upload come documenti, preservando i byte.
- Download, esportazione di cartelle e apertura di una copia con l'applicazione associata.
- Rinomina e spostamento senza ri-upload; deduplicazione esatta nello stesso archivio.
- Cestino logico e ripristino; coda persistente, progresso, annullamento e gestione crash.
- Navigazione offline e apertura di file già in cache.
- Esportazione del catalogo e recupero su installazione pulita.

### Rinviato

Montaggio come unità Windows, modifica trasparente tramite programmi esterni, sincronizzazione automatica delle directory locali, scritture concorrenti da più PC, anteprime complesse, ricerca nei contenuti, chunking oltre il limite Telegram, garbage collection remota e UI della cronologia versioni.

Offline si consulta lo stato confermato. Le intenzioni di modifica possono restare pendenti localmente, ma sono rivalidate online prima del commit. Una copia aperta e modificata da un altro programma non viene ricaricata automaticamente.

## 2. Decisioni architetturali

| Decisione | Scelta iniziale | Motivo e verifica richiesta |
| --- | --- | --- |
| Piattaforma | Windows x64, Rust MSVC | Allineata al PC attuale; moduli platform per futura portabilità |
| GUI | egui/eframe + egui_extras | Anche UI in Rust; spike su input, tabella, accessibilità e drag-and-drop |
| Telegram | TDLib JSON attraverso adattatore FFI | Evita di implementare MTProto e delega stato Telegram/trasferimenti |
| FFI | td_create_client_id, td_send, td_receive, td_execute della build fissata | Un solo ricevitore, ownership esplicita; non mescolare API legacy |
| Catalogo | SQLite tramite rusqlite | Indici e transazioni senza server |
| Concorrenza | UI sul main thread, Tokio per orchestrazione, thread DB e ricevitore TDLib | Nessun blocco del rendering; ownership chiara |
| Identità | UUID logici separati dai riferimenti Telegram | Nomi, percorsi e file_id non sono identità permanenti |
| Ricerca v1 | Prefisso su chiave normalizzata e ordinamento BINARY | Semantica prevedibile; FTS5 viene dopo |
| Recupero | Eventi append-only ordinati + checkpoint completi | Nessuna dipendenza dal DB originale del PC |
| Scrittura | Un committer seriale per archivio | Ordine totale con protocollo semplice e verificabile |
| Cifratura v1 | Nessuna cifratura applicativa dei contenuti | Assunzione esplicita per prototipo personale; da cambiare prima di dati sensibili |

Crate candidate: Tokio, serde/serde_json, rusqlite, uuid, sha2, thiserror, tracing, egui/eframe/egui_extras, Unicode normalization, percorsi applicativi, file locking e credenziali Windows. Fissare versioni, feature, licenze e MSRV nello spike e tracciare Cargo.lock. Non esiste un requisito di adottare sempre l'ultima versione.

TDLib è C++: il codice applicativo è Rust ma il pacchetto contiene dipendenze native. Prima della distribuzione verificare anche l'ammissibilità del caso d'uso rispetto ai [termini Telegram](https://core.telegram.org/api/terms); il piano non certifica tale compatibilità.

## 3. Componenti e dipendenze

```text
UI egui / CLI
  -> Application service (Tokio)
       -> Catalog actor (SQLite)
       -> Transfer manager (staging, hashing, cache)
       -> Commit coordinator (una catena per vault)
       -> Telegram adapter
            -> ricevitore unico TDLib -> Telegram
       -> Platform (segreti, percorsi, lock, apertura file)
```

Il dominio non conosce UI, SQL o TDLib. Protocol dipende dal dominio; catalog implementa persistenza; telegram implementa la porta remota; app orchestra; desktop e CLI chiamano app. JSON e tipi Telegram non escono dall'adattatore.

I comandi hanno ID di correlazione e canali bounded. Gli aggiornamenti affidabili sono applicati in ordine e non vengono scartati. Progresso e snapshot UI sono coalescenti e ricostruibili tramite query. Nessuna transazione SQLite rimane aperta durante una chiamata di rete. Un consumer UI lento non deve bloccare il ricevitore TDLib.

## 4. Modello e invarianti

| Entità | Significato |
| --- | --- |
| Vault | Archivio, root, account, canale, writer e formato |
| Node | File/cartella logico: ID stabile, parent, nome, revisione |
| Version | Collegamento immutabile fra file e contenuto |
| Blob | Byte immutabili, SHA-256 e dimensione |
| Remote object | Messaggio Telegram che conserva il blob |
| Operation | Intenzione persistente, stato e tentativi |
| Event | Mutazione confermata e riproducibile |
| Checkpoint | Stato completo a una precisa testa della catena |
| Remote observation | Messaggio rilevato, marker, stato di disponibilità |

Invarianti:

1. Root unica, immutabile e non eliminabile. Ogni altro nodo ha un parent cartella nello stesso vault; nessun ciclo.
2. Nomi attivi unici per cartella secondo la normalizzazione v1; percorsi ricostruiti dai parent.
3. Un file confermato ha una versione corrente; contenuto mancante significa indisponibilità, non eliminazione del nodo.
4. operation_id, event_id, node_id, version_id e blob_id hanno significati distinti. Replay identico produce una sola mutazione.
5. Il commit richiede la conferma remota finale, non la sola risposta iniziale di sendMessage.
6. Mutazione, avanzamento head e registrazione dell'evento applicato avvengono nella stessa transazione SQLite.
7. SHA-256 riguarda i byte: file_id e remote.unique_id TDLib non lo sostituiscono.
8. Cache, byte trasferiti, autenticazione e percorsi locali non sono stato remoto autorevole.
9. Un errore di rete/permesso o la rimozione dalla cache TDLib non dimostrano una cancellazione permanente.

## 5. Strutture dati e complessità

N = nodi, K = righe restituite, Q = trasferimenti, D = profondità, B = byte del file. Costi del modello, non garanzie temporali.

| Esigenza | Struttura | Costo atteso e limiti |
| --- | --- | --- |
| Elenco per nome | B-tree SQLite parziale (vault_id,parent_id,name_key,node_id) sui nodi attivi | Circa O(log N + K) per pagina compatibile con indice; join e sort diversi aggiungono costo |
| Nodo per ID | Primary key, piccola cache HashMap | O(log N) persistente, O(1) medio in cache |
| Breadcrumb | Risalita parent con cache antenati | D lookup; profondità massima v1 256 |
| Rinomina/spostamento | Aggiornamento nodo e indici | Nessuna riscrittura dei path discendenti; controllo ciclo O(D), verifica profondità massima può richiedere la visita del sottoalbero |
| Ricerca prefisso | Indice globale (vault_id,name_key,node_id) | Range BINARY, senza LIKE con wildcard iniziale |
| Dedup esatta | Indice unico (vault_id,sha256,size) | Hashing O(B); lookup indicizzato, disponibilità da verificare |
| Coda pronta | BinaryHeap, priorità + tie-break FIFO | O(log Q); ricostruibile da DB |
| Cache dati | LRU pesata in byte | Esclude file aperti/pin, budget effettivo in byte |
| Replay | Indici unici sequenza/event/operazione | Proporzionale agli eventi e alle mutazioni applicate |
| Recupero iniziale | Scanner history con cursore persistente | O(messaggi del canale), senza scaricare tutti i documenti dati |

Non caricare albero o risultati completi in RAM. Figli lazy, pagine iniziali da 200 righe, cache limitata e invalidazione per revisione. La virtualizzazione grafica evita di disegnare tutto ma non sostituisce la paginazione.

Normalizzazione v1: NFC, lowercase Unicode, NFC, con implementazione/versione fissata. Non equivale a case folding completo o collation Windows. Ricerca per prefisso tramite intervallo BINARY. FTS5 eventuale resta un indice derivato e ricostruibile. Trie, Bloom filter e indici aggiuntivi richiedono prima evidenza di un collo di bottiglia.

## 6. Protocollo remoto e consistenza

Documenti remoti: bootstrap, dati binari, eventi JSON, parti checkpoint e checkpoint root. Caption brevi permettono scoperta rapida, ma l'autorità è il documento validato. Nome marker non è una misura di autenticazione.

### Scrittura

1. Persistenza dell'intenzione e staging dei byte.
2. Upload dati e conferma del messaggio definitivo; gli upload possono essere concorrenti.
3. Un solo committer sceglie un'operazione pronta e la rivalida contro il catalogo corrente.
4. Assegna seq = head + 1, crea byte immutabili dell'evento con previous hash, ID e precondizioni; li salva prima dell'invio.
5. Invia l'evento, ne attende conferma, poi applica catalogo e head nella medesima transazione.
6. Solo ora può essere emesso l'evento successivo.

Un invio ambiguo congela il committer e attiva riconciliazione; non cambia sequenza o payload e non alloca eventi successivi. Duplicati con stessi byte sono innocui. Payload diversi per la stessa sequenza/operazione/identità producono conflitto e sola lettura. Non si sceglie automaticamente un ramo.

Consistenza eventuale tra PC e canale con replay deterministico; nessuna promessa di transazione distribuita o invio exactly-once.

### Recupero

1. Catturare un limite superiore della history e scansionare il canale fino a quel limite, salvando i cursori.
2. Validare bootstrap e checkpoint; scegliere lo stato completo più avanzato con catena compatibile, non solo generation/pin più alto.
3. Ricostruire un nuovo database e applicare gli eventi successivi, senza lacune e verificando revisioni/hash.
4. Senza checkpoint ripartire dal bootstrap. Una lacuna non risolvibile ferma il replay all'ultima testa valida in modalità degradata.
5. Verificare integrità, sostituire il catalogo solo dopo validazione e recuperare messaggi oltre il limite superiore.

Checkpoint: solo stato confermato, versioni/blob referenziati, riferimenti remoti e registri di idempotenza necessari al replay. Esclusi segreti, cache, path locali e intenzioni pendenti. La v1 conserva tutta la history e non fa compattazione distruttiva.

Il restore apre inizialmente in sola lettura. Per scrivere si deve aver spento il vecchio writer e riconciliato la head remota. Il lock locale impedisce due processi sul PC, ma Telegram non offre un lock distribuito compare-and-swap: il singolo writer è un vincolo operativo.

## 7. Trasferimenti e cache

Upload da una copia staging immutabile, con SHA-256 calcolato durante la copia. Controllare cambiamenti del sorgente prima/dopo; una lettura ordinaria non garantisce uno snapshot coerente se un'altra applicazione scrive contemporaneamente.

Distinguere preparazione, invio dati, attesa conferma dati, attesa commit, invio evento, esito sconosciuto, completamento ed errore. Dopo riavvio riconciliare TDLib e marker; un contatore byte locale non garantisce ripresa esatta dall'offset.

Download su .part, verifica dimensione/hash, flush e pubblicazione in cache. Esportazione su temporaneo nella cartella destinazione, con policy esplicita per collisioni e overwrite. Aperture e pin impediscono eviction; per l'apertura esterna usare una copia separata per non mutare il blob della cache.

Budget distinti per staging, cache verificata e cache interna TDLib. La ripresa di un job deve riconoscere i temporanei presenti. Un file oltre il limite effettivo dell'account viene rifiutato prima di trasferire byte. Attese esplicite Telegram prevalgono sul backoff locale.

Import di directory: batch limitati, parent creati prima dei figli, job padre persistente; reparse point/symlink non seguiti. Export di cartelle: snapshot dei riferimenti, job figli e report parziale, senza transazione gigante.

## 8. Esperienza desktop

Albero lazy a sinistra, breadcrumb e ricerca in alto, tabella centrale con nome/dimensione/stato, trasferimenti in basso. Stati distinguibili: remoto, offline, pendente, errore, contenuto mancante e sola lettura per conflitto.

Selezione tramite node_id, non indice di riga. Risposte query obsolete scartate usando generation ID. Input/scorciatoie/drag-and-drop non devono bloccare rendering durante hash o rete. JSON, sequenze e dettagli FFI compaiono solo nella diagnostica, non nei flussi normali.

## 9. Privacy e sicurezza

Un canale privato non fornisce cifratura end-to-end. Nella v1 il contenuto e i metadati non sono cifrati dall'applicazione. La protezione del DB TDLib non cifra automaticamente SQLite applicativo o cache.

Sessioni e credenziali fuori da Git e dai log. Windows Credential Manager/DPAPI per il segreto locale del DB TDLib; login code e password 2FA non vengono persistiti. DLL caricata da percorso applicativo esplicito, evitando ricerca in cartelle non controllate.

Parser remoto con limiti per byte, record, profondità e lunghezza stringhe. Hash/catena rilevano incoerenza, ma non autenticano contro chi può riscrivere l'intero canale. Nessuna cancellazione remota automatica nella v1. Conservare backup indipendente dei dati importanti: perdere account o documenti non è risolvibile dal solo manifest.

## 10. Roadmap con criteri di uscita

| Milestone | Dipende da | Risultato | Criterio per procedere |
| --- | --- | --- | --- |
| M0: ambiente e decisioni | — | Toolchain, build TDLib, formato e dipendenze fissati | DLL caricabile, licenze registrate, policy privacy esplicita |
| M1: spike Telegram CLI | M0 | Login, canale, upload/download, history, riavvio | Byte identici, ID finale distinto dal temporaneo, sessione ripristinata |
| M2: dominio e DB | M0 | Modello, schema, query, outbox, migrazioni | Invarianti, paginazione e crash locale verificati |
| M3: protocollo e fake remoto | M2 | Reducer, catena e fault injection | Replay equivalente, duplicati ignorati, conflitti/lacune rilevati |
| M4: trasferimenti reali | M1–M3 | Staging, upload/commit, cache, import/export | Crash/timeout senza perdita dello stato confermato, hash verificati |
| M5: recupero | M4 | Checkpoint, restore, riconciliazione | Catalogo equivalente su nuova directory dati |
| M6: GUI MVP | M2, M4, M5 | Explorer, auth, ricerca, cestino, trasferimenti | Scenario completo e offline senza blocchi |
| M7: release | M6 | Benchmark, installer, CI, backup, guida utente | Installazione pulita, recovery e matrice guasti superati |

Prima attività: M0/M1 su canale di prova con dati non sensibili. M2 può avanzare dopo le decisioni di formato; M3 si collega al backend reale solo dopo M1. Niente date inventate: rivedere l'impegno dopo spike TDLib e recupero remoto. La guida dettaglia la sequenza di ogni milestone.

## 11. Prestazioni e verifica

Target proposti sul PC dell'utente, da misurare in release registrando CPU, RAM, SSD e dataset:

- Dataset da 10 mila, 100 mila e 1 milione di nodi, inclusa una cartella molto larga e profondità limite.
- Prima pagina di 200 nodi e ricerca indicizzata: p95 sotto 100 ms a cache calda, rete esclusa.
- Frame tipico UI entro 16,7 ms; progresso coalescente circa 10 volte al secondo.
- RAM non proporzionale al numero totale di nodi; obiettivo iniziale RSS sotto 400 MiB a 100 mila nodi, distinguendo TDLib.
- File letti in streaming, buffer iniziale 1 MiB da profilare; nessun file completo in RAM.
- Metriche distinte per query, rendering, staging/hash, rete, history scan, restore e cache.

Test di dominio/reducer; integrazione SQLite; fake remoto con timeout/crash; prove reali opt-in TDLib; QA manuale desktop. La CI ordinaria non usa l'account personale Telegram.

Release completa solo se l'archivio si ricostruisce senza DB originale e un crash dopo conferma remota ma prima del commit locale non produce un secondo file logico.

## 12. Rischi e sviluppi successivi

| Rischio | Contromisura e limite |
| --- | --- |
| Perdita account/canale/documenti | Copia indipendente dei file importanti; niente garanzia da object storage |
| Latenza, flood wait | Concorrenza limitata, coda persistente, attese del servizio rispettate |
| Invio dall'esito incerto | Evento immutabile, marker, scansione, dedup; committer sospeso |
| Due writer | Lock locale, vincolo operativo, rilevamento fork; multiwriter richiede protocollo nuovo |
| Cancellazione evento | Checkpoint validi e fallback; fermarsi su lacune non risolvibili |
| Crescita metadati | Streaming e paginazione; misurare prima della compattazione |
| Incompatibilità TDLib | Build/schema fissati, smoke test, installazione Windows pulita |
| Disco pieno | Budget distinti, cleanup di soli orfani riconciliati |

Dopo v1: chunking con manifest ordinato e hash per parte; cifratura autenticata con recovery chiavi e formato nuovo; versioni nella UI; FTS5; più writer; eventuale drive virtuale. Ogni estensione richiede specifica del formato e migrazione prima del codice.

## 13. Fonti primarie

Consultate il 5 novembre 2026; API da riallineare allo schema della build TDLib adottata.

- [TDLib: concetti](https://core.telegram.org/tdlib/getting-started), [JSON e threading](https://core.telegram.org/tdlib/docs/td__json__client_8h.html), [build](https://github.com/tdlib/td#building)
- [Conferma invio](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1update_message_send_succeeded.html), [history](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1get_chat_history.html), [cancellazioni/cache](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1update_delete_messages.html)
- [File e limiti](https://core.telegram.org/api/files), [riferimenti remoti](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1remote_file.html), [API ID](https://core.telegram.org/api/obtaining_api_id), [termini](https://core.telegram.org/api/terms)
- [SQLite query planner](https://www.sqlite.org/queryplanner.html), [indici parziali](https://www.sqlite.org/partialindex.html), [WAL](https://www.sqlite.org/wal.html), [backup](https://www.sqlite.org/backup.html), [FTS5](https://www.sqlite.org/fts5.html)
- [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/), [Tokio channels](https://docs.rs/tokio/latest/tokio/sync/index.html)
- [egui](https://github.com/emilk/egui), [tabella virtualizzata](https://docs.rs/egui_extras/latest/egui_extras/struct.TableBody.html)
