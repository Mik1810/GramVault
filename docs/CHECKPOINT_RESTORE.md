# Checkpoint e restore — GV-20 / #21

Codice: `crates/app/src/recovery/checkpoint.rs`, `crates/catalog/src/checkpoint.rs`. Formato v1 e validazione delle parti in `crates/protocol/src/checkpoint.rs` (GV-10).

## Creazione (su comando)

1. **Snapshot**: un'unica transazione di lettura scrive su file tutti i record dello stato confermato, nell'ordine obbligatorio del formato: nodi (cestinati compresi), blob, versioni, oggetti remoti e registro completo `applied_events`. Non contiene outbox, staging, cache, sessioni né intenzioni. La transazione si chiude prima di qualsiasi invio.
2. **Parti**: i record vengono divisi in parti con un header, entro 16 MiB ciascuna; il limite è configurabile solo per i test. Dimensione e SHA-256 si calcolano sui byte esatti, in streaming.
3. **Pubblicazione**: le parti vengono caricate come `GV1 CHECKPOINT_PART` e ognuna deve essere confermata. Solo alla fine viene pubblicata la root `GV1 CHECKPOINT`, con head, genesis, conteggi e riferimenti ordinati con dimensione e hash.
4. **Registrazione**: la tabella `checkpoints` traccia gli stati `preparing`, `sending`, `complete` e `failed`, con il messaggio della root. Una parte non confermata lascia un documento orfano: il checkpoint non viene pubblicato e si può rifare. Gli eventi e i checkpoint precedenti restano.

## Restore

1. **Destinazione**: si ripristina in un catalogo nuovo e vuoto, in una directory separata. L'identità arriva dal bootstrap verificato (`VaultSeed`). Il canale non viene modificato.
2. **Verifica completa prima di scrivere**: i candidati vengono provati dal più recente. Per ognuno si controllano la root (formato, identità di vault, radice, writer e genesis, chat), poi ogni parte: header, dimensione, hash, ordine, unicità, conteggi e catena del registro dal genesis alla head. Nulla viene scritto finché tutte le parti non sono valide.
3. **Popolamento**: avviene in un'unica transazione con i trigger attivi. I nodi passano da una tabella di staging e vengono inseriti dal genitore ai figli; un nodo irraggiungibile (ciclo o orfano) annulla tutto. Seguono il controllo delle chiavi esterne, la verifica che il registro corrisponda alla head e un `integrity_check`. La disponibilità delle copie remote riparte da `unknown`.
4. **Fallback**: un candidato rifiutato viene riportato con un motivo stabile (`missing_document`, `part_hash_mismatch`, `invalid_part`, `invalid_records`, `identity_mismatch`, `invalid_tree`, …) e non si mescola mai con un altro. Se nessun checkpoint è valido, si riparte dal bootstrap e si riproducono tutti gli eventi.
5. **Eventi successivi**: dopo il checkpoint si fa una scansione della history (GV-19). Gli eventi che il checkpoint già contiene non vengono riscaricati (PERF-02, 12 dicembre): il registro del checkpoint riporta il messaggio di ogni evento, verificato con tutta la catena, e un messaggio della history con lo stesso indirizzo e la stessa operazione nella didascalia viene segnato come valido senza leggerlo. Il numero `seq` della didascalia non conta, perché non è autenticato. Ogni altro messaggio di evento viene scaricato e controllato: uno con lo stesso seq di un evento registrato ma hash diverso è un fork e blocca il vault. Se manca un evento successivo, la ricostruzione si ferma all'ultima head coerente e il report indica gli eventi non risolti; un evento già coperto dal checkpoint e poi sparito dal canale non ferma più nulla.
   - «Ricostruisci» (presa in carico di un archivio non cifrato) e lo sblocco di un archivio cifrato su un PC nuovo provano i checkpoint trovati nella lettura iniziale del canale, dal più recente. Fino all'11 dicembre «Ricostruisci» non li usava e ripartiva sempre dal bootstrap.
6. **Avanzamento** (UI-03, 12 dicembre): durante «Ricostruisci», lo sblocco con ricostruzione e «Verifica il ripristino» la finestra mostra una barra con la fase, la percentuale e il tempo stimato. Le fasi sono quattro:
   - controllo del canale, senza totale;
   - download del checkpoint, in byte delle parti indicate dalla root, con i byte della parte in corso presi dall'avanzamento dei trasferimenti;
   - lettura della storia, con i messaggi letti e una percentuale stimata dai numeri dei messaggi, dal più recente fino all'inizio del canale;
   - applicazione delle modifiche come «X di N», dove N sono le modifiche da scaricare davvero, cioè quelle che il checkpoint non contiene.

   Il tempo stimato compare per il checkpoint e per le modifiche, dalla velocità osservata negli ultimi 20 secondi. Il backend riporta solo conteggi (`rebuild_progress.rs`) e la finestra li legge nello stato del poll (`rebuild`); la barra sparisce alla fine del comando, anche in caso di errore.
7. **Sola lettura**: il report separa la ricostruzione dei metadati dalla raggiungibilità dei documenti, che viene verificata in modo lazy al primo download (GV-16). Il vault ripristinato resta in sola lettura (`writable: false`) finché l'operatore non conferma che l'altro PC è spento: il protocollo v1 non ha un lock distribuito.

## Pubblicazione del catalogo ripristinato

`gramvault_catalog::publish::replace_catalog(restored, live)` va chiamata con entrambi i cataloghi chiusi. Per ciascuno esegue un `integrity_check`, riversa il WAL nel file principale (`wal_checkpoint(TRUNCATE)`) e passa al journal `DELETE`, così resta un solo file chiuso. Se un'altra connessione è ancora aperta, si ferma senza toccare nulla. Il catalogo precedente viene rinominato `….before-restore-<istante>` e conservato. Se il rename finale fallisce, il precedente torna al suo posto. Alla riapertura il catalogo torna in WAL. Test: `the_restored_catalog_replaces_the_old_one_only_when_closed`.

## Riferimento portabile

`export_reference` scrive un piccolo file JSON (`gramvault-restore-reference`, versione 1) con l'identità del vault, il genesis, la chat e la root dell'ultimo checkpoint completo, con la sua head. Non contiene credenziali, sessione, staging né percorsi locali. `load_reference` lo rilegge e la sua root diventa il primo candidato di `restore`, letto direttamente anche quando la scansione della history è incompleta. Il file non è un'autorità: root e parti vengono comunque validate per intero, e una head più recente può esistere sul canale. Test: `a_portable_reference_starts_a_restore_by_direct_lookup`.

## Adattatore TDLib

Creazione e ripristino dei checkpoint sono provati sul canale reale dal 28 novembre 2026 ([prova del vault reale](validation/LIVE_VAULT.md)). `TdDocuments` invia le parti solo se sono file regolari sotto la cartella di staging del vault, entro 16 MiB, e la root solo dopo averla validata e averne confrontato vault e checkpoint con il marker. Per questo con TDLib la cartella di lavoro del checkpoint deve stare dentro lo staging del vault.

## Checkpoint automatici

Dal 1 dicembre 2026 il driver crea da solo un checkpoint quando, dall'ultimo completo, si sono accumulate almeno N modifiche confermate. La cadenza è scelta nelle Impostazioni: un interruttore («Checkpoint automatici», attivo di default) e, solo se attivo, uno slider con 100, 200, 500, 1.000 o 2.000 modifiche (default 500). Le misure di [GV-26](validation/GV-26.md) danno circa 0,42 s per evento da riscaricare: con 500 un ripristino riscarica al massimo circa 3,5 minuti di eventi. Questo vale dal 12 dicembre (PERF-02): prima il ripristino riscaricava anche tutti gli eventi già contenuti nel checkpoint, e la durata cresceva con tutta la storia dell'archivio.

- **Cadenza bilanciata** (#65, 18 dicembre): lo slider è il minimo. La soglia effettiva è `max(slider, stima / 40 KB)`, con tetto a 100.000. La stima è la dimensione del checkpoint calcolata dai conteggi del catalogo (`checkpoint_estimate`), compreso il registro di tutte le modifiche applicate. Un checkpoint arriva quando riscaricare le modifiche successive costerebbe circa quanto scaricarlo. `checkpoint_status` restituisce `estimated_bytes` e `balanced_every`, e le Impostazioni mostrano la frequenza effettiva quando supera lo slider. Misure in [GV-26](validation/GV-26.md#cadenza-bilanciata-dei-checkpoint-65-18-dicembre).
- **Pulizia dei checkpoint superati** (#65, 18 dicembre). È un interruttore delle Impostazioni («Elimina i checkpoint superati»), spento di default, inviato con `auto_checkpoint { every, prune }`. Quando è attivo, dopo ogni checkpoint riuscito (automatico o «Crea ora») e alla sua accensione, il driver esegue `prune_checkpoints` in un momento di riposo. Ne tiene `KEEP_CHECKPOINTS` = 2 completi, il più recente e una riserva:
  - prima rilegge le root dei due da tenere e controlla che ogni loro parte sia sul canale con la sua dimensione. Se uno non è intero, non cancella niente (`blocked`);
  - per ogni checkpoint più vecchio rilegge e valida la root, cancella prima le parti e per ultima la root, poi toglie la riga locale. Un'interruzione lascia la root e la pulizia successiva riprende. Un checkpoint con la root già sparita viene solo dimenticato;
  - `delete_checkpoint_document` cancella un messaggio solo se il suo marker è proprio la root o la parte attesa di quel checkpoint e di questo archivio, e solo con l'autorità di scrittura. Le cancellazioni sono segnate come proprie, quindi non producono avvisi.
  - La traccia registra `checkpoints_pruned` (tenuti, eliminati, documenti, byte, lasciati). `checkpoint_status` restituisce `superseded`. Le parti orfane di un checkpoint fallito non sono registrate in locale e restano. Un riferimento portabile a un checkpoint eliminato ricade sulla scansione del canale.
  - Prova reale (18 dicembre, «Mik's storage», CLI `create_checkpoint` poi `prune_checkpoints`): tenuti 170 e 108, eliminati root e parte del 6 (2 documenti), nessun avviso nella traccia; «Try a restore» dal 170 identico al PC. La CLI ha anche `checkpoint_status`.
  - Test: `the_cleanup_keeps_two_checkpoints_and_deletes_only_the_older_ones`, `the_cleanup_deletes_nothing_when_a_kept_checkpoint_is_broken`, `the_checkpoint_cleanup_follows_the_setting`.
- La finestra comunica l'impostazione con `auto_checkpoint { every }` (0 = spenti) a ogni apertura dell'archivio e a ogni modifica. Finché non la riceve, il driver non crea checkpoint automatici. `every` oltre 100.000 viene rifiutato.
- Il controllo avviene al massimo una volta al minuto e solo a riposo: archivio aperto, nessuna operazione in coda, nessun download o lettura in corso, connessione pronta. Un checkpoint fallito riprova dopo 15 minuti.
- `checkpoint_status` restituisce head, seq e data dell'ultimo checkpoint completo e le modifiche successive. Le Impostazioni lo mostrano («Ultimo checkpoint: N modifiche fa, il …») con il pulsante «Crea ora».
- Test: `automatic_checkpoints_wait_for_the_setting_and_back_off_after_a_failure`.
- Collegare la UI di restore (#24).
