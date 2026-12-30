# GramVault — specifica iniziale del protocollo v1

Stato: wire format v1 fissato da [GV-10 / #11](https://github.com/Mik1810/GramVault/issues/11) con parser, serializer e fixture byte-level nel crate `gramvault-protocol`; lo schema esatto è nella [sezione 12](#12-schema-wire-congelato-gv-10). Nato come bozza per [GV-00 / issue #1](https://github.com/Mik1810/GramVault/issues/1) dai passi 10–11 della [guida](IMPLEMENTATION_GUIDE.md). Replay, committer e reducer restano a GV-11/#12; le tabelle Unicode di `name_key` restano a GV-06/#7. Nessun dato reale va caricato prima che anche questi siano completati.

Le parole DEVE e NON DEVE descrivono i requisiti da implementare, non garanzie già verificate. Per perimetro, budget e read_only_reason vale [ADR 0001](decisions/0001-v1-scope.md). Una modifica incompatibile a questa baseline richiede aggiornamento esplicito di ADR, protocollo e issue interessate prima di caricare dati reali.

## 1. Autorità e versioni

Un vault identifica archivio, root e writer. La configurazione locale identifica account e canale autorizzati. UUID logici, riferimenti Telegram e nomi sono concetti separati. I documenti nel canale vengono scoperti tramite history/marker, ma il catalogo si modifica soltanto dopo validazione del contenuto protocollo.

- protocol_version=1 descrive envelope, eventi e loro semantica.
- normalization_version=1 descrive equivalenze dei nomi; è dichiarata nel bootstrap e nel checkpoint.
- checkpoint_version=1 descrive root e record snapshot; ha decoder distinto dal flusso eventi.
- database_schema_version è esclusivamente locale e NON compare nel wire format per imporre migrazioni agli altri client.

Aggiornare un indice SQLite NON DEVE comportare re-upload dei blob o riscrittura della history. Un protocollo ignoto blocca replay e scrittura. Un checkpoint ignoto può essere scartato soltanto in favore di un altro percorso di recovery completo e compatibile; il client NON DEVE applicarne parzialmente i record.

## 2. Rappresentazioni e integrità

| Valore | Wire | Regola |
| --- | --- | --- |
| UUID logico | Stringa lowercase con trattini | Validare forma canonica; ruoli node/blob/version/event/operation/writer distinti |
| SHA-256 | Stringa lowercase di 64 cifre hex | Hash dei byte esatti, non degli oggetti ri-serializzati |
| chat_id/message_id | Stringa decimale canonica con segno se necessario | Convertire con controllo nel tipo TDLib appropriato; ID finale del messaggio, non temporaneo |
| seq, revision, size | Intero JSON, mai float | Range 0..9.223.372.036.854.775.807; seq eventi e revision iniziali >=1 |
| Timestamp | Stringa UTC RFC3339 | Informativa; non determina ordine della catena |
| Nome | Stringa UTF-8 valida | Regole ADR, massimo originale 255 byte; name_key derivata con normalization_version |

JSON UTF-8 senza BOM; il producer scrive i byte una volta sola e li salva integralmente prima dell'invio. Il consumer NON DEVE normalizzare newline, spazi o ordine dei campi prima di calcolare l'hash. Non serve una canonicalizzazione globale JSON per i retry: si riusano i medesimi byte. Un retry che rigenera JSON semanticamente uguale ma con byte diversi viola questo contratto.

Nessun campo event_hash autoreferenziale dentro l'evento: `event_hash = SHA256(event_bytes)`. L'hash vive nel catalogo/registro di replay e nel prev_event_hash del successivo. `blob.sha256` riguarda i byte originali del file; ID TDLib e marker non lo sostituiscono.

Hash e catena rilevano differenze e incoerenze; NON sono firme e non difendono contro chi può sostituire l'intero archivio remoto. La v1 non cifra nomi, eventi o contenuti.

## 3. Documenti e discovery

| Documento | Contenuto | Caption breve indicativa |
| --- | --- | --- |
| Bootstrap | Identità/policy del vault | GV1 BOOTSTRAP vault=<uuid> |
| Data | Byte originali del file come documento Telegram | GV1 DATA vault=<uuid> op=<uuid> blob=<uuid> |
| Data, parte (#87) | Una parte dei byte originali, documento `<nome>.001`…`.999` | GV1 DATA vault=<uuid> op=<uuid> blob=<uuid> part=<n> |
| Event | JSON envelope + mutazione | GV1 EVENT vault=<uuid> op=<uuid> seq=<n> |
| Checkpoint part | JSONL di record snapshot | GV1 CHECKPOINT_PART vault=<uuid> cp=<uuid> part=<n> |
| Checkpoint root | Riferimenti ordinati/hash delle parti | GV1 CHECKPOINT vault=<uuid> cp=<uuid> |

Caption e nome del documento non sono autorità o autenticazione. Scaricare e validare un documento di controllo prima di applicarlo. Il file dati si verifica con hash quando letto/scaricato; recovery dei metadati non deve scaricare tutti i blob. Documento senza marker = esterno/Da organizzare. Marker invalido = osservazione diagnostica senza mutazione. Ricerca Telegram e pin accelerano discovery ma non sostituiscono history completa di fallback.

## 4. Bootstrap e genesis

Campi obbligatori da formalizzare nello schema GV-10: protocol_version, vault_id, root_node_id, writer_id, normalization_version, created_at e policy max_depth/max_name_utf8_bytes. Checkpoint version compare nei documenti checkpoint, non viene dedotta dal DB.

Il bootstrap confermato crea root directory a profondità 0 e revision 1. La root non è spostabile, rinominabile o eliminabile. Stato iniziale: `head_seq=0`, `head_hash=SHA256(bootstrap_bytes)`; quest'ultimo è genesis_hash. Il primo evento ha seq=1 e prev_event_hash=genesis_hash.

Il client salva bytes del bootstrap prima dell'invio e attende messaggio finale confermato. Copie con stesso vault_id e hash identico sono duplicati fisici; stesso vault_id con bootstrap diverso è conflitto. Bootstrap diversi con vault_id diversi nello stesso canale richiedono selezione esplicita, mai inizializzazione automatica.

## 5. Envelope evento

Campi obbligatori:

| Campo | Significato |
| --- | --- |
| protocol_version | Versione envelope/semantica supportata |
| vault_id | Archivio a cui applicare la modifica |
| writer_id | Writer dichiarato nel bootstrap |
| seq | head_seq + 1 per un evento nuovo |
| event_id | Identità immutabile del documento evento |
| operation_id | Identità dell'intenzione logica, mantenuta su retry |
| prev_event_hash | Hash dell'evento precedente o genesis |
| kind | Uno dei tipi ammessi nella tabella seguente |
| payload | Campi della mutazione del tipo indicato |

event_id e operation_id non sono intercambiabili, anche se una mutazione v1 nasce da una singola intenzione. La posizione di un messaggio Telegram non sostituisce seq. Niente campo temporale viene usato per risolvere fork.

## 6. Mutazioni e precondizioni

Lo schema esatto dei payload e dei campi opzionali viene congelato in GV-10; i requisiti sotto sono obbligatori per tale schema.

| kind | Input necessario | Regole ed effetto |
| --- | --- | --- |
| dir_create | Nuovo node_id, parent_id, name | Parent attivo/cartella nello stesso vault, nome disponibile, profondità valida; directory revision=1 |
| file_create | Nuovi node_id/version_id, parent_id, name e riferimento blob | Crea file con versione corrente; parent/nome/profondità validi |
| node_rename | node_id, expected_revision, name | Nodo attivo non-root, stessa cartella, unicità; incrementa revisione una volta |
| node_move | node_id, expected_revision, nuovo parent_id | Nodo attivo non-root, parent attivo/cartella, niente ciclo, profondità valida per tutto il sottoalbero e nome disponibile; incrementa revisione |
| file_version_add | node_id, expected_revision, nuovo version_id, riferimento blob | Nodo file attivo, preserva versione precedente, cambia corrente e incrementa revisione |
| node_trash | node_id, expected_revision, deleted_at | Nodo attivo non-root; directory senza figli attivi; soft delete e revisione+1 |
| node_restore | node_id, expected_revision, parent_id e name finali | Nodo cestinato, parent attivo, niente ciclo/profondità invalida, nome disponibile; clear deleted_at e revisione+1 |
| node_purge | node_id, expected_revision | Nodo cestinato senza figli; rimuove nodo e versioni, il contenuto non più usato va in coda per la cancellazione dal canale ([dettagli](PERMANENT_DELETE.md)) |
| file_create_parts | Come file_create, con un nuovo blob a parti | Come file_create; ogni parte è un documento del canale non ancora usato (#87) |
| file_version_add_parts | Come file_version_add, con un nuovo blob a parti | Come file_version_add; ogni parte è un documento del canale non ancora usato (#87) |

Riferimento blob: lo schema DEVE distinguere esplicitamente le varianti senza combinazioni ambigue: blob esistente per blob_id nello stesso vault, nuovo blob con blob_id, size, sha256 e locator remoto confermato, oppure (#87) nuovo blob a parti con blob_id, size, sha256 e la lista ordinata delle parti confermate. Il blob a parti viaggia solo con i tipi `_parts`. Nuovo ID con hash/size già presenti non crea un duplicato logico: il producer deve rivalidare dedup prima di assegnare la sequenza. Il reducer rifiuta la violazione della chiave unica invece di correggere silenziosamente il payload. Per blob esistente, l'accessibilità viene ricontrollata dal percorso upload prima del riuso; il replay può ricostruire una referenza ormai missing senza cambiare gli eventi storici.

Versioni sono immutabili; version_id non si riutilizza. La versione corrente appartiene allo stesso node e vault. Inserire un figlio non incrementa automaticamente la revisione del parent. Non si creano percorsi persistenti da riscrivere per tutti i discendenti.

Cestino directory: job locale post-order, restore pre-order; eventi singoli e riprendibili. Bloccare modifiche locali concorrenti al sottoalbero durante il job; il reducer verifica comunque le invarianti. Nessuna transazione atomica remota su un batch di file. Una collisione al restore richiede nuova intenzione/scelta di nome, non overwrite implicito.

## 7. Producer, outbox e punto di commit

1. Allocare operation_id e salvare intenzione locale prima di confermare l'accettazione all'interfaccia. Per file, preparare staging immutabile e hash.
2. Caricare il documento dati se non riusabile, aspettando la conferma del messaggio definitivo. Completamento upload dei byte non equivale a conferma del messaggio.
3. Mettere operazione ready_to_commit. Il singolo committer la rivalida contro il catalogo corrente, incluse revisioni, parent, nome e dedup.
4. In transazione locale assegnare seq=head+1, creare event_id, byte evento e hash, salvarli nell'outbox. Non assegnare seq prima della preparazione del contenuto.
5. Inviare il documento evento e attendere conferma finale. ID temporaneo eventualmente restituito dalla richiesta resta accessorio e viene sostituito dal definitivo.
6. In transazione SQLite applicare mutazione, inserire applied_events, aggiornare head e marcare intenzione complete. Solo dopo COMMIT il catalogo/UI lo considerano confermato.
7. Solo dopo il punto 6 emettere l'evento successivo. I job dati possono restare concorrenti; c'è una sola sequenza eventi in volo.

Un risultato di rete ambiguo mantiene evento e byte immutabili, blocca il committer e avvia riconciliazione. Nessuna nuova seq per aggirare un errore. Retry mantiene seq, event_id, operation_id e payload. L'invio può produrre copie fisiche; l'idempotenza è garantita dal reducer previsto, non da una transazione fra Telegram e SQLite. La v1 NON promette exactly-once remoto.

## 8. Consumer, replay e conflitti

1. Validare limiti, sintassi, envelope, protocollo e identità vault/writer. Calcolare hash sui bytes originali.
2. Consultare applied_events per seq, event_id e operation_id. Tutti i riferimenti già noti devono concordare con lo stesso evento/hash; mismatch su una qualsiasi identità è conflitto.
3. Copia identica già applicata: AlreadyApplied, nessuna revisione/nuovo nodo. Non rifiutare un duplicato solo perché seq <= head.
4. Evento nuovo: richiedere seq=head+1 e prev_event_hash=head_hash. Se seq più avanti, conservare candidato, cercare gap e sospendere scrittura; non saltare eventi.
5. Applicare tutte le precondizioni del dominio contro lo stato corrente; errore invalida il replay da quel punto, senza mutazioni parziali.
6. In un'unica transazione aggiornare entità, registro e head. Rollback ripristina tutto, compreso lo stato dell'intenzione locale se presente.

History viene letta in pagine e può arrivare in ordine inverso; ordinare per seq e conservare candidati sul DB. Due payload diversi per stessa seq/identità o previous hash incompatibile producono event_fork, non un merge per timestamp. Dal 12 dicembre 2026 (STORAGE-03, [regola dello sdoppiamento](FORK_RESOLUTION.md)) due eventi sorelle, stessa seq e stesso previous hash, si decidono con l'ordine dei messaggi del canale: vale quello arrivato prima, l'altro e gli eventi agganciati a lui vengono messi da parte senza bloccare; il catalogo che aveva applicato l'evento arrivato dopo resta in sola lettura e registra di aver perso. Gli altri conflitti producono event_fork come prima. Tipo/versione evento ignoti non vengono ignorati. Apertura resta all'ultima head validata con motivo di blocco e report.

## 9. Checkpoint e recupero

Checkpoint v1 descrive uno snapshot coerente a seq/head_hash e genesis_hash. Esporta solo stato confermato: root/nodi inclusi cestinati, versioni conservate, blob referenziati, locator remoti e registro applied_events. Esclude auth, segreti, cache, path locali, outbox e intenzioni pendenti.

Parti JSONL ordinate e generate in streaming; ciascuna ha indice, lunghezza e SHA-256 nei riferimenti root. Pubblicare root soltanto dopo conferma di tutte le parti. Root include protocol_version, checkpoint_version, normalization_version, vault_id, checkpoint_id, seq/head_hash, genesis_hash, conteggi e lista ordinata di locator/hash/size delle parti. I record e conteggi esatti saranno congelati con GV-10 e realizzati in GV-20.

Restore in DB temporaneo: bootstrap -> ultimo checkpoint completo/compatibile -> replay successivo senza gap -> check integrità -> catch-up. Verificare registro checkpoint contro candidati osservati anche pre-checkpoint per non nascondere fork. Checkpoint incompleto/corrotto non sostituisce uno valido; senza snapshot valido ripartire dal genesis se la history lo consente. Un gap non risolvibile lascia l'ultima testa valida in sola lettura.

Checkpoint e blob sono verifiche diverse: recuperare tutti i metadati NON dimostra che ogni documento dati sia ancora disponibile. Una cancellazione permanente marca remote object missing senza eliminare la struttura; indisponibilità o cache eviction non dimostrano cancellazione. Conservare tutti gli eventi nella v1, senza compattazione distruttiva. I checkpoint superati si possono eliminare, solo su scelta dell'utente e tenendone due completi ([pulizia](CHECKPOINT_RESTORE.md#checkpoint-automatici)).

## 10. Limiti parser e compatibilità da congelare

- Bootstrap, evento e checkpoint root: massimo 1 MiB ciascuno.
- Parte checkpoint: massimo iniziale 16 MiB; parsing record per record, non JSON globale in RAM.
- JSON: nessuna chiave duplicata o campo inatteso nella v1; limiti espliciti a profondità, stringhe e array prima dell'uso reale.
- Snapshot: numero parti, record e byte aggregati limitati e configurabili; controllare spazio del volume temporaneo. Un singolo documento piccolo non autorizza import illimitato.
- Name/depth come nel bootstrap e nell'ADR; policy di normalization fissata, non dipendente implicitamente dall'aggiornamento della toolchain.

Chiuso in #11 (sezione 12): schema completo di ogni mutazione e record checkpoint, limiti numerici del parser, campi e tipi, fixture byte-level positive/negative e test round-trip che mantengono intatti i byte originali. Ancora aperto: tabelle Unicode/versione esatta della normalizzazione, assegnate a GV-06/#7, perché il wire trasporta il nome originale e non `name_key`.

## 11. Verifica richiesta alle milestone successive

| Scenario | Esito richiesto |
| --- | --- |
| Replay identico due volte | Stesso catalogo/head e una sola mutazione |
| Crash fra conferma remota e transazione locale | Riconciliazione applica la stessa operazione |
| Due copie identiche dell'evento | AlreadyApplied, niente nuova versione |
| Stessa identità con hash diverso | Sola lettura e report fork |
| seq+2 prima di seq+1 | Candidato conservato, nessun salto |
| Errore durante mutazione SQL | Nessuna modifica a nodi/registro/head |
| Protocollo superiore ignoto | Stop prima dell'evento, nessuna modifica remota |
| DB ricreato senza originale | Stesso catalogo semantico da remoto |
| Blob cancellato dopo commit | Struttura conservata, missing segnalato |

Questa issue verifica la presenza/coerenza del contratto; questi scenari saranno eseguiti con parser, DB, fake backend e TDLib nelle rispettive milestone. Riferimenti tecnici delle dipendenze nel [registro](DEPENDENCIES.md); il protocollo applicativo qui descritto è una scelta di GramVault, non una capacità garantita da Telegram.

## 12. Schema wire congelato (GV-10)

Implementazione di riferimento: `crates/protocol` (`wire.rs`, `checkpoint.rs`, `caption.rs`, `scalars.rs`, `limits.rs`, `hashing.rs`). Fixture: [tests/fixtures/protocol/v1](../tests/fixtures/protocol/v1), con `manifest.json` che elenca hash dei positivi e codice d'errore atteso dei negativi. Il test `crates/protocol/tests/v1_fixtures.rs` fallisce se il producer scriverebbe byte diversi: cambiare le fixture è un cambio di formato da revisionare. I file a parti (#87) hanno fixture proprie in [tests/fixtures/protocol/v1-parts](../tests/fixtures/protocol/v1-parts), verificate da `v1_parts_fixtures.rs`; le fixture v1 restano invariate.

### 12.1 Regole comuni

- JSON UTF-8 senza BOM e senza dati dopo il valore. Il parser rigoroso rifiuta chiavi duplicate a ogni livello, numeri non interi o fuori da u64, campi inattesi e campi mancanti. I campi annullabili devono essere presenti con `null`: l'omissione non vale come null.
- Il producer serializza in forma compatta, con i campi nell'ordine delle tabelle sotto. Il consumer accetta spazi JSON arbitrari, ma l'hash riguarda sempre i byte ricevuti (testato con un evento pretty-printed: stesso contenuto, hash diverso).
- Prima della decodifica tipizzata si leggono `protocol_version` (e `checkpoint_version` nel root). Un valore diverso da 1 produce `unknown_protocol_version` o `unknown_checkpoint_version` invece di un errore di schema, anche se il documento contiene campi nuovi. `unknown_protocol_version`, `unknown_normalization_version` e `unknown_event_kind` corrispondono a `read_only_reason=unknown_protocol`; un checkpoint con versione ignota si scarta in favore di un altro percorso di recupero.
- Scalari: UUID minuscolo con trattini, mai nil né max; SHA-256 di 64 cifre hex minuscole; `chat_id` e `message_id` come stringhe decimali canoniche (nessun `+`, zero iniziale o `-0`), con `chat_id < 0` (solo canali) e `message_id > 0` (solo ID definitivo); seq, revision, size e contatori interi in `0..=9223372036854775807`; timestamp `YYYY-MM-DDTHH:MM:SS[.f{1,9}]Z` con data reale, solo informativo.
- Nome: nome originale non normalizzato, 1–255 byte UTF-8, diverso da `.` e `..`, senza `/`, `\` o caratteri di controllo Unicode (Cc, NUL compreso). `name_key` non viaggia nel wire.

### 12.2 Limiti del parser

| Documento | Byte massimi | Profondità | Stringa/chiave | Array | Chiavi per oggetto |
| --- | --- | --- | --- | --- | --- |
| Bootstrap, evento | 1 MiB | 8 (6 prima di #87) | 1024 byte | 999 elementi: solo la lista delle parti | 16 |
| Root checkpoint | 1 MiB | 5 | 1024 byte | 1024 parti | 16 |
| Record checkpoint (una riga) | 16 KiB, newline compreso | 4 | 1024 byte | nessun array | 16 |
| Parte checkpoint | 16 MiB | — | — | — | — |

Budget di restore configurabili (`CheckpointBudget`), con questi default: 1024 parti, 16 GiB totali, 20 milioni di record. Si verificano sul root prima di scaricare le parti.

### 12.3 Bootstrap

`{"protocol_version":1,"vault_id","root_node_id","writer_id","normalization_version":1,"created_at","policy":{"max_depth","max_name_utf8_bytes"}}`

`vault_id`, `root_node_id` e `writer_id` sono distinti; `max_depth` vale 1–256 e `max_name_utf8_bytes` 1–255 (default 256 e 255). `genesis_hash = SHA256(bytes)`.

### 12.4 Evento

`{"protocol_version":1,"vault_id","writer_id","seq","event_id","operation_id","prev_event_hash","created_at","kind","payload"}`

Aggiunta rispetto alla bozza: `created_at` (UTC, informativo) è obbligatorio nell'envelope, perché il replay deve ricostruire `versions.created_at` in modo deterministico; non ordina la catena. `seq >= 1`. `event_id`, `operation_id` e gli ID nuovi introdotti dalla mutazione (node, version, blob nuovo) sono distinti fra loro, e `node_id != parent_id`. `check_vault` lega l'evento al bootstrap: stesso vault e writer, nessuna mutazione sulla root, nomi entro la policy. Seq rispetto alla head, prev hash e precondizioni sul catalogo restano al reducer.

| kind | payload |
| --- | --- |
| dir_create | node_id, parent_id, name |
| file_create | node_id, parent_id, name, version_id, blob |
| node_rename | node_id, expected_revision, name |
| node_move | node_id, expected_revision, parent_id |
| file_version_add | node_id, expected_revision, version_id, blob |
| node_trash | node_id, expected_revision, deleted_at |
| node_restore | node_id, expected_revision, parent_id, name |
| node_purge | node_id, expected_revision |
| file_create_parts | node_id, parent_id, name, version_id, blob (solo `new_parts`) |
| file_version_add_parts | node_id, expected_revision, version_id, blob (solo `new_parts`) |

`expected_revision >= 1`. `blob` è un oggetto con esattamente una chiave: `{"existing":{"blob_id"}}`, `{"new":{"blob_id","size","sha256","remote":{"chat_id","message_id"}}}` oppure, per un file a parti (#87), `{"new_parts":{"blob_id","size","sha256","parts":[{"size","sha256","remote"}]}}`. Le varianti non si combinano.

File a parti (#87): `size` e `sha256` sono quelli del file intero; `parts` elenca da 2 a 999 documenti nell'ordine `.001`, `.002`…, e i loro byte uniti in quell'ordine sono il file. Ogni parte misura da 1 byte a 4000 MiB, le dimensioni sommate valgono `size` e i locator delle parti sono distinti (`identity_collision` altrimenti). `new_parts` è ammesso solo con `file_create_parts` e `file_version_add_parts`, che a loro volta lo richiedono: ogni altra combinazione dà `invalid_field`. Il reducer controlla inoltre che le parti stiano nel canale del vault, che nessuna sia già usata da un altro blob e che nessuna coincida con il documento dell'evento.

Un client che non conosce i file a parti (fino alla 1.1.0) legge i due tipi nuovi come `unknown_event_kind`: si ferma prima dell'evento e apre il vault in sola lettura con `unknown_protocol`, che la finestra mostra come modifiche di una versione più recente di GramVault. Gli eventi senza parti restano identici al v1.

### 12.5 Caption

Grammatica esatta con spazi singoli, nessuno spazio finale e nessuna riga aggiuntiva, al massimo 256 byte:

```text
GV1 BOOTSTRAP vault=<uuid>
GV1 DATA vault=<uuid> op=<uuid> blob=<uuid>
GV1 DATA vault=<uuid> op=<uuid> blob=<uuid> part=<intero 1–999>
GV1 EVENT vault=<uuid> op=<uuid> seq=<intero >= 1>
GV1 CHECKPOINT_PART vault=<uuid> cp=<uuid> part=<intero >= 0>
GV1 CHECKPOINT vault=<uuid> cp=<uuid>
```

Classificazione: testo che non inizia con `GV<cifre> ` → esterno; `GV<n>` con n diverso da 1 → versione sconosciuta; `GV1 ` fuori grammatica → marker invalido, che resta in diagnostica senza mutazione. Gli interi seguono la forma canonica. Il campo `part=` (#87) è facoltativo solo dopo `blob=` e vale 1–999; un client fino alla 1.1.0 legge quella didascalia come marker invalido, senza conseguenze sul catalogo.

### 12.6 Checkpoint

Root: `{"protocol_version":1,"checkpoint_version":1,"normalization_version":1,"vault_id","root_node_id","writer_id","checkpoint_id","created_at","seq","head_hash","genesis_hash","counts":{"nodes","blobs","versions","remote_objects","blob_parts","applied_events"},"parts":[{"index","size","sha256","remote"}]}`

- `counts.blob_parts` (#87) si scrive solo se maggiore di zero; se manca vale 0. Così un checkpoint senza file a parti ha gli stessi byte di prima. Un client fino alla 1.1.0 rifiuta un root che lo contiene come campo inatteso, scarta quel checkpoint e ripiega su un altro percorso di recupero, dove incontra l'evento `_parts` e si ferma come sopra.
- I quattro ID sono distinti. Con `seq=0` vale `head_hash=genesis_hash`. `counts.applied_events = seq`, cioè una voce di registro per evento applicato, e `counts.nodes >= 1`.
- `parts` non è vuoto; gli indici sono 0, 1, 2… in ordine, ogni `size` vale 1 byte–16 MiB e i locator remoti sono distinti.

Parte: JSONL, con ogni riga terminata da LF (niente CRLF, righe vuote o ultima riga senza LF). La prima riga è `{"header":{"checkpoint_version":1,"vault_id","checkpoint_id","part"}}` e deve corrispondere a root e indice. Seguono record con una sola chiave di tipo:

| Tipo | Campi | Chiave d'ordine |
| --- | --- | --- |
| node | node_id, parent_id\|null, kind `dir`/`file`, name\|null, revision, current_version_id\|null, deleted_at\|null | node_id |
| blob | blob_id, size, sha256 | blob_id |
| version | version_id, node_id, blob_id, created_at | version_id |
| remote_object | blob_id, remote | blob_id, message_id |
| blob_part (#87) | blob_id, index 1–999, size 1 byte–4000 MiB, sha256, remote | blob_id, index |
| applied_event | seq, event_id, operation_id, event_hash, prev_event_hash, remote | seq |

Le sezioni compaiono nell'ordine della tabella, anche attraverso le parti, e dentro ciascuna sezione le chiavi sono strettamente crescenti: così l'unicità si prova senza memoria aggiuntiva. Solo la root ha `parent_id` e `name` null ed è una directory attiva a revision 1. Un file ha `current_version_id`, una directory no. La disponibilità dei blob è un'osservazione e non entra nello snapshot.

`CheckpointAssembler` verifica: header di ogni parte, dimensione e SHA-256 rispetto al root, ordine e unicità, conteggi esatti, presenza della root e continuità della catena `applied_event` dal genesis fino a `seq` e `head_hash`. I record letti sono provvisori finché `end_part` e `finish` non riescono: il restore li scrive soltanto in un DB temporaneo. Foreign key e invarianti dell'albero restano al restore (GV-20/#21).

### 12.7 Fuori da GV-10

Conversione verso i newtype del dominio (GV-06/#7), tabelle Unicode di `name_key` (GV-06/#7), catena e reducer (GV-11/#12), creazione dei checkpoint dal catalogo e restore (GV-20/#21), uso nella scansione history e validazione dei byte bootstrap in GV-04 (GV-19/#20).