# Intenzioni persistenti e outbox — GV-09 / #10

Il registro salva l'intenzione prima di restituire accettazione all'app. Operazione, trasferimento e documento evento hanno stati distinti. Le nuove API sono servizi locali: non copiano file e non avviano invii Telegram. Copia/hash e trasporti reali, reducer e scheduler rimangono nelle rispettive issue.

## Accettazione e identità

1. L'app crea `OperationService` con un `CatalogHandle`.
2. `draft(vault_id, action, data_plan)` assegna un operation_id casuale, prima dell'invio al catalogo.
3. Il chiamante può aggiungere dipendenze da altre operazioni e revisioni richieste dei nodi. Sono limitate a 128 ciascuna, senza duplicati. Le dipendenze devono esistere già nello stesso vault; non si possono aggiungere cicli riferendosi a operazioni future.
4. `submit(draft.clone()).await` restituisce successo solo dopo COMMIT. Conservare il draft per riprovare se manca l'ack: stessa identità e stessa intenzione restituiscono il record esistente, senza creare una seconda operazione. Una modifica del contenuto richiede un nuovo draft/ID.
5. L'intenzione può essere salvata mentre attende un genitore locale non ancora applicato; la validazione del dominio avviene quando inizia la preparazione e di nuovo prima di assegnare l'evento.

Il payload JSON locale v1 contiene comando tipizzato, piano dati (`None` oppure sorgente assoluta per upload), dipendenze e precondizioni. Non è il payload wire remoto. Filebytes e documenti evento rimangono separati dal JSON dell'intenzione. I testi di errore sono codici enum stabili; nessuna risposta del server o credenziale viene copiata in last_error.

## Transizioni persistenti

Ogni `OperationUpdate` contiene vault, operation_id ed expected_revision. Se un callback arriva dopo una nuova transizione, `OperationChanged` impedisce di sovrascriverla. Trasferimento/outbox e nuova revisione operazione vengono aggiornati nella medesima transazione IMMEDIATE.

```mermaid
flowchart LR
  Q[queued] --> P[preparing]
  Q --> R[ready_to_commit]
  P --> D[data_sending]
  D --> U[data_unknown]
  D --> R
  U --> R
  P --> R
  R --> E[event_sending]
  E --> X[event_unknown]
  X --> E
  E --> C[complete]
```

Retry, fallimento e cancellazione sono percorsi aggiuntivi, con regole descritte sotto. Il futuro runner deve persistere BeginDataSend/BeginEventSend **prima** dell'effetto remoto.

| Fase | API / prossimo passo dopo riapertura |
| --- | --- |
| queued | BeginPreparation rivalida dominio/dipendenze; metadata-only può usare MetadataReady direttamente |
| preparing, upload non pronto | Preparare o verificare staging; DataPrepared salva percorso, size e SHA-256 |
| preparing, upload pronto | DispatchPreparedData; il futuro runner deve verificare lo staging prima di BeginDataSend |
| data_sending | ReconcileData: non ripetere il send alla cieca; temp ID e contatori restano registrati |
| data_unknown | Solo riconciliazione o cancellazione esplicita dell'intenzione; nessun retry automatico |
| ready_to_commit | Rivalidare dominio e revisioni, poi FreezeEvent; nessuna seq riservata durante l'upload |
| event_sending / outbox prepared | DispatchFrozenEvent con gli esatti byte salvati |
| event_sending / outbox sending | ReconcileEvent, perché il processo può essere terminato dopo l'invio |
| event_unknown | ReconcileEvent; nessuna nuova assegnazione nel medesimo vault |
| evento assente dal canale | ResendEvent: senza numero di messaggio da Telegram, se il canale non ne ha traccia per due minuti gli stessi byte tornano da inviare ([condizioni](RECOVERY_GUARANTEES.md#2-one-upload-in-parts-from-staging-to-replay)) |
| event_sending / outbox confirmed | ApplyConfirmedEvent; la sola conferma Telegram non equivale ad applicazione locale |
| complete | Nessun reinvio |
| retry_wait | Attendere retry_due_ms, poi ResumeRetry riprende la fase salvata |
| failed | Intervento o nuovo draft; audit conservato |
| cancelled | Nessun evento locale assegnato; possibili dati orfani, senza cancellazione remota automatica |

### File a parti (#87, migrazione 0013)

Un file oltre il limite di un documento (2000 MiB) viene preparato senza copiarlo: una sola lettura calcola lo SHA-256 del file intero e di ogni parte da 1900 MiB, e `PartsPrepared` salva in `transfer_parts` dimensione, hash e stato `pending` di ciascuna, accanto a size e hash del file in `transfers`. L'operazione resta poi in `data_sending` per tutte le parti, che si inviano una alla volta e in ordine:

| Passo | Effetto |
| --- | --- |
| BeginDataSend | Una volta per giro di invio, come per un documento unico: deduplicazione e conteggio dei tentativi |
| BeginPartSend | Durevole prima dell'invio; solo per la prossima parte e senza un'altra parte in volo |
| PartPending | Registra il messaggio temporaneo della parte |
| PartAmbiguous | La parte va in `unknown`, l'operazione in `data_unknown`: solo riconciliazione |
| PartConfirmed | Ricevuta della parte (mai il messaggio di un'altra parte); l'ultima porta il trasferimento a `complete` e l'operazione a `ready_to_commit` |

Un errore noto riporta a `pending` solo la parte in volo; dopo `ResumeRetry` si riparte dalla prima parte non confermata. `Cancel` lascia in dubbio solo una parte in volo: le confermate restano nel canale come orfane, le altre non partono più. `DataPending`, `DataAmbiguous` e `DataConfirmed` sono rifiutati per un'operazione a parti. Al congelamento l'evento `file_create_parts` o `file_version_add_parts` elenca le parti confermate in ordine, e `FreezeEvent` lo confronta parte per parte con `transfer_parts`. Lo staging tiene una parte alla volta (`<op>.pNNN.ready`), copiata dal file originale e controllata sull'hash del piano: un file cambiato nel frattempo fa fallire l'operazione con `source_changed` prima dell'invio della parte cambiata.

### Archivi cifrati (#90, migrazione 0014)

Un archivio cifrato (protocollo v2) ha `protocol_version` 2 e in `vaults.recipient_sha256` l'impronta della chiave pubblicata dal bootstrap. Il catalogo non salva la chiave: la riceve in memoria con `CatalogHandle::unlock`, che la confronta con l'impronta. Senza chiave l'archivio è bloccato: `reserve_event` e `apply_confirmed` rispondono `Locked` e nessun evento viene congelato o applicato. Con la chiave l'evento si cifra al congelamento (`Event::seal`) e si apre al replay (`ValidatedEvent::open`); l'outbox tiene i byte cifrati, e al caricamento ne controlla solo lo SHA-256, perché il chiaro è stato confrontato con l'intenzione al congelamento. Un evento in chiaro in un archivio cifrato è rifiutato come non valido.

Dimensione e SHA-256 del file cifrato stanno in `stored_size` e `stored_sha256`: in `blobs` per un file intero, in `blob_parts` per ogni parte, in `transfers` e `transfer_parts` per un invio, accanto a quelli del chiaro. `FreezeEvent` li confronta con il `stored` dell'evento. I checkpoint li esportano nei record `blob` e `blob_part`; il ripristino li rifiuta in un archivio v1 e controlla che in un archivio cifrato ogni blob abbia il suo documento cifrato oppure le sue parti.

Una ricezione tardiva di conferma dati/evento può risolvere un retry salvato. Conferme dati e conferme evento richiedono il chat_id del vault; quelle evento anche l'hash esatto congelato. Gli identificatori finali devono essere positivi; un temp ID non può essere usato come riferimento finale. Il futuro adattatore è responsabile di verificare la provenienza della ricevuta reale prima di chiamare queste API: qui non viene inventata una conferma Telegram.

## Congelamento dell'evento

`FreezeEvent` riceve i byte prodotti dal protocollo, li riparsa e confronta vault, writer, operation_id, seq=head+1, previous hash e azione con l'intenzione. Ripete la validazione del dominio e delle revisioni nella stessa transazione. Un nuovo blob richiede size/hash e riferimento finale del trasferimento confermato; un blob esistente deve essere ancora nel catalogo. Metadata-only usa lo stesso percorso outbox.

L'indice unico parziale consente un solo evento non applicato per vault. Anche un errore su un evento già assegnato non libera la sequenza. Trigger proteggono seq, event_id, hash e byte dalle modifiche; i retry conosciuti conservano esattamente gli stessi valori. Non vengono creati nuovi byte a partire dal payload dopo un invio ambiguo.

`MarkApplied` richiede outbox confirmed e una riga applied_events coerente con ricevuta, hash, previous hash e head del vault. Nel percorso della #12, `apply_confirmed` applica la proiezione e completa l'operazione direttamente nella stessa transazione SQLite. La fixture della #10 resta una prova isolata della transizione `MarkApplied`. [Reducer e commit seriale](validation/GV-11.md)

## Retry e cancellazione

`RetryKnownFailure` è per un errore il cui esito è **noto**, non per un timeout ambiguo. Salva fase di ripresa, codice e scadenza UTC in millisecondi; not_before conserva la rappresentazione temporale leggibile a precisione di secondi. retry_due_ms è il valore autoritativo per il timer. `ResumeRetry` rifiuta l'esecuzione anticipata. attempts conta gli inizi di invio dati/evento.

Per un upload noto fallito, la ripresa registra una fase preparata; BeginDataSend apre un nuovo tentativo e azzera i contatori di quel tentativo. Dopo un'interruzione ambigua non viene aperto automaticamente un tentativo nuovo. Per un evento noto fallito vengono riusati i byte immutabili; gli stati unknown non accettano questa scorciatoia.

Prima del congelamento, Cancel conserva l'intenzione, eventuali ricevute dati e stato cancelled. Dopo il congelamento registra solo cancel_requested e mantiene il percorso di riconciliazione: non può rimuovere un evento e creare un buco nella catena. Non viene eliminato alcun messaggio Telegram. Il fallimento terminale locale è ammesso prima dell'outbox; un evento congelato resta un impegno da risolvere.

## Progresso e recovery

La UI può aggiornare i contatori in memoria per ogni callback. `ProgressGate`, uno per task di trasferimento, consente flush ordinari al massimo ogni 500 ms; un flush finale può essere forzato. Una scrittura fallita non avanza il gate. Il catalogo verifica revisione operazione, fase, monotonia e limite size. Le transizioni di fase sono comunque persistite subito, indipendentemente dal gate.

`pending_operations` restituisce pagine di riepiloghi limitate a 1000 righe, senza caricare tutti i payload o i file evento. `operation` riapre una singola intenzione con trasferimento, outbox e `next_step()` deterministico. Le revisioni richieste vengono controllate di nuovo quando sono completate le dipendenze; una rename non segue automaticamente una move applicata nel frattempo alla revisione sbagliata.

Solo nodes/versions/blobs applicati e head autorevole appartengono alla struttura del vault. Salvare intenzioni, progressi o un evento confermato non materializza nodi né fa avanzare head. Il futuro checkpoint writer deve leggere la proiezione autorevole e non unire le intenzioni pendenti.

## Schema e confini

Migrazione 0004: revisione CAS, resume_state, retry_due_ms, SHA-256 del trasferimento, operation_dependencies, indici e trigger. Le migrazioni pubblicate 0001–0003 restano invariate. Backup API e rollback dell'upgrade sono verificati. Nessuna libreria nuova: serde è riutilizzata dal workspace anche nel catalogo.

Il committer della #12 usa questi stati e il reducer per completare l'evento in modo atomico. I passi #14 e #15 introducono il percorso dei dati reali, #16 lo [scheduler, i retry e la cancellazione](SCHEDULER.md) e #22 la riconciliazione con TDLib e history.
