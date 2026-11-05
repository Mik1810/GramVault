# GramVault — specifica iniziale del protocollo v1

Stato: bozza di implementazione per [GV-00 / issue #1](https://github.com/Mik1810/GramVault/issues/1), estratta e resa esplicita dai passi 10–11 della [guida](IMPLEMENTATION_GUIDE.md). Nessun serializer, parser o replay implementato. Prima di M3, [GV-10 / #11](https://github.com/Mik1810/GramVault/issues/11) deve fissare schema completo, tabelle Unicode, limiti del parser e fixture interoperabili; GV-11/#12 realizza il committer/reducer.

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

Riferimento blob: lo schema DEVE distinguere esplicitamente due varianti senza combinazioni ambigue: blob esistente per blob_id nello stesso vault, oppure nuovo blob con blob_id, size, sha256 e locator remoto confermato. Nuovo ID con hash/size già presenti non crea un duplicato logico: il producer deve rivalidare dedup prima di assegnare la sequenza. Il reducer rifiuta la violazione della chiave unica invece di correggere silenziosamente il payload. Per blob esistente, l'accessibilità viene ricontrollata dal percorso upload prima del riuso; il replay può ricostruire una referenza ormai missing senza cambiare gli eventi storici.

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

History viene letta in pagine e può arrivare in ordine inverso; ordinare per seq e conservare candidati sul DB. Due payload diversi per stessa seq/identità o previous hash incompatibile producono event_fork, non un merge per timestamp. Tipo/versione evento ignoti non vengono ignorati. Apertura resta all'ultima head validata con motivo di blocco e report.

## 9. Checkpoint e recupero

Checkpoint v1 descrive uno snapshot coerente a seq/head_hash e genesis_hash. Esporta solo stato confermato: root/nodi inclusi cestinati, versioni conservate, blob referenziati, locator remoti e registro applied_events. Esclude auth, segreti, cache, path locali, outbox e intenzioni pendenti.

Parti JSONL ordinate e generate in streaming; ciascuna ha indice, lunghezza e SHA-256 nei riferimenti root. Pubblicare root soltanto dopo conferma di tutte le parti. Root include protocol_version, checkpoint_version, normalization_version, vault_id, checkpoint_id, seq/head_hash, genesis_hash, conteggi e lista ordinata di locator/hash/size delle parti. I record e conteggi esatti saranno congelati con GV-10 e realizzati in GV-20.

Restore in DB temporaneo: bootstrap -> ultimo checkpoint completo/compatibile -> replay successivo senza gap -> check integrità -> catch-up. Verificare registro checkpoint contro candidati osservati anche pre-checkpoint per non nascondere fork. Checkpoint incompleto/corrotto non sostituisce uno valido; senza snapshot valido ripartire dal genesis se la history lo consente. Un gap non risolvibile lascia l'ultima testa valida in sola lettura.

Checkpoint e blob sono verifiche diverse: recuperare tutti i metadati NON dimostra che ogni documento dati sia ancora disponibile. Una cancellazione permanente marca remote object missing senza eliminare la struttura; indisponibilità o cache eviction non dimostrano cancellazione. Conservare tutti gli eventi e checkpoint nella v1, senza compattazione distruttiva.

## 10. Limiti parser e compatibilità da congelare

- Bootstrap, evento e checkpoint root: massimo 1 MiB ciascuno.
- Parte checkpoint: massimo iniziale 16 MiB; parsing record per record, non JSON globale in RAM.
- JSON: nessuna chiave duplicata o campo inatteso nella v1; limiti espliciti a profondità, stringhe e array prima dell'uso reale.
- Snapshot: numero parti, record e byte aggregati limitati e configurabili; controllare spazio del volume temporaneo. Un singolo documento piccolo non autorizza import illimitato.
- Name/depth come nel bootstrap e nell'ADR; policy di normalization fissata, non dipendente implicitamente dall'aggiornamento della toolchain.

Da chiudere in #11 prima di chiamare il formato congelato: schema completo di ogni mutazione e record checkpoint, limiti numerici del parser, liste campi/tipizzazione, tabelle Unicode/versione esatta, fixture byte-level positive/negative e test round-trip che mantengano intatti gli originali. Restano lavoro delle issue tecniche dedicate, non funzionalità già presenti.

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
