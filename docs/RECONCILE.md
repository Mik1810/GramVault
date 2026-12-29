# Riconciliazione e modifiche esterne — GV-21 / #22

Codice: `crates/app/src/recovery/reconcile.rs`, conteggi del report in `crates/catalog/src/content.rs`.

`Reconciler::reconcile` viene eseguito all'avvio, alla riconnessione e quando un altro PC scrive sul canale. Che un evento arrivi dall'invio locale o dalla history, conta come commit solo quando è confermato e applicato dal reducer.

## Passaggi

1. **Invii incerti**: le operazioni con dati o evento dall'esito incerto vengono riprese. Se la ricevuta confermata viene trovata, l'operazione prosegue o si completa con lo stesso `operation_id`. Altrimenti resta ambigua, senza reinvii alla cieca e senza assegnare nuove `seq`. Fa eccezione un evento che il canale sicuramente non ha: parte di nuovo con gli stessi byte ([condizioni](RECOVERY_GUARANTEES.md#2-one-upload-in-parts-from-staging-to-replay)).
2. **Dati senza evento**: un'operazione con i dati confermati resta `ready_to_commit`, e sarà il committer a congelare l'evento se l'intenzione è ancora valida.
3. **History**: la scansione incrementale (GV-19) riprende dal cursore, e il replay applica gli eventi confermati ma non ancora applicati. Un evento con lo stesso ID ma hash diverso è un fork: il vault passa in sola lettura e l'hash autorevole non viene mai riscritto. Dal 12 dicembre (STORAGE-03) uno sdoppiamento tra due eventi sorelle si decide con l'ordine dei messaggi: il PC che ha applicato l'evento arrivato prima mette da parte l'altro ramo e resta scrivibile (`replay_set_aside` nel rapporto), quello che ha applicato l'evento arrivato dopo resta in sola lettura. [Regola](FORK_RESOLUTION.md).
4. **Copie remote**: quelle con disponibilità `unknown` vengono ricontrollate per riferimento, entro un limite configurabile.
   - Trovata con la dimensione attesa: `available`.
   - Messaggio assente: `missing`.
   - Al suo posto c'è un documento diverso: `inaccessible`.
   - Errore transitorio: resta `unknown`.
   I byte si verificano solo quando vengono letti per intero (GV-16): un documento raggiungibile ma alterato viene scoperto al download e non viene mai aperto.
5. **Cancellazioni** (`apply_deletion`, da `updateDeleteMessages`): una rimozione dalla cache (`from_cache`) mantiene il riferimento remoto, mentre una cancellazione permanente marca la copia `missing`.
6. **Accesso**: con permessi persi (`Access::Denied`) il passaggio si ferma senza modificare coda e catalogo, e le scritture restano sospese. Con la rete assente (`Access::Unreachable`) l'archivio è irraggiungibile, che non vuol dire vuoto.

## Report

`ReconcileReport` riporta separatamente:
- l'ultima head coerente e l'eventuale motivo della sola lettura;
- il perimetro della history osservata (stato della scansione);
- le operazioni risolte e quelle ancora ambigue;
- le copie remote per stato (`available`, `unknown`, `missing`, `inaccessible`);
- i blob verificati per hash, cioè letti per intero e corrispondenti, e quelli non ancora verificati;
- le operazioni pendenti, i dati orfani osservati (documenti dati di operazioni sconosciute, fallite o annullate) e gli eventi non risolti.

Nessun messaggio viene cancellato dal canale.

**Copie identiche (#61).** Se l'invio dei dati di un file viene ripetuto, per una risposta persa o un riavvio, sul canale restano due documenti dati con la stessa operazione e lo stesso blob nella didascalia. Dopo la scansione, `record_duplicate_copies` registra quello non ancora noto come un'altra copia del blob, già noto tramite l'altro documento della stessa operazione, con disponibilità `unknown`. Il ricontrollo che segue ne legge la dimensione e un download ne verifica lo SHA-256. Non nasce nessuna modifica logica e nulla viene cancellato; il download prova le copie in ordine, quindi usa quella di riserva se la prima sparisce. Il report conta le copie registrate (`copies_recorded`). Un documento dati la cui operazione non ha nessuna copia registrata resta un dato orfano.

Il controllo locale del catalogo, che non contatta il canale, è descritto in [CATALOG_CHECK](CATALOG_CHECK.md).

## Nell'app desktop

Il driver (`ChannelCheck` in `crates/app/src/driver/schedule.rs`) esegue il controllo del canale:

- **all'apertura di ogni archivio** (`startup_check`), con la connessione pronta, il permesso di scrittura valido e nessun download in corso. L'esito compare sempre in un avviso.
- **dopo ogni riconnessione** (`reconnect_check`): una caduta in «Rete assente» o «Connessione in corso» dopo il primo controllo lo rende di nuovo dovuto. I controlli sono distanziati di almeno 5 minuti, così un Wi-Fi instabile non li ripete di continuo. L'esito compare solo se c'è qualcosa da sapere: accesso perso, sola lettura, copie mancanti o inaccessibili, invii incerti, eventi non applicabili, o modifiche arrivate dal canale e applicate. Un controllo in ordine resta silenzioso.
- **dopo un messaggio di un altro PC** (`channel_recheck`, dall'11 dicembre 2026, STORAGE-02). All'apertura il driver apre il canale in TDLib (`openChat`; `closeChat` cambiando archivio): per i canali TDLib consegna i messaggi nuovi solo con la chat aperta. Un messaggio nuovo nel canale che arriva già inviato, senza `sending_state`, viene da un altro dispositivo dello stesso account: i nostri invii arrivano ancora «in invio». Due secondi dopo l'ultimo di una raffica il driver rilegge la storia nuova, senza controllare copie e senza far ripartire la verifica delle copie. Le modifiche dell'altro PC vengono applicate e compaiono da sole; un conflitto mette subito l'archivio in sola lettura.
- **ogni 5 minuti senza controlli** (`channel_recheck`): la stessa lettura leggera, per un aggiornamento che TDLib non avesse consegnato.

Le letture `channel_recheck` mostrano un avviso solo per novità: modifiche applicate, accesso perso o uno stato di sola lettura diverso dall'ultimo mostrato. Copie già note come mancanti e un blocco già segnalato non vengono ripetuti. Resta possibile un conflitto tra due modifiche fatte a uno o due secondi di distanza: il protocollo v1 non ha un blocco condiviso tra PC, e il conflitto viene rilevato, non fuso. Prova reale: [STORAGE-01](validation/STORAGE-01.md).

Ogni passaggio controlla fino a 20 copie remote e scrive una riga `channel_check` nel `vault-trace.jsonl` dell'archivio, con il motivo (`startup_check`, `reconnect_check`, `channel_recheck`, `command`, `cli`), la durata e i conteggi, senza nomi né contenuti.

Il resoconto nella finestra (`CheckReport.tsx`) traduce il report in righe leggibili: accesso, scrittura o motivo della sola lettura, ultima modifica confermata, copie per stato, file verificati per contenuto (SHA-256) sul totale, modifiche in coda, invii incerti e risolti, eventi non applicabili e dati orfani. Compare in Impostazioni → Manutenzione → «Controlla il canale» e, quando un controllo automatico trova problemi, nell'avviso sotto «Resoconto». `updateDeleteMessages` permanenti e la sospensione con `StopJobs` sono collegati dal 30 novembre ([adattatore TDLib](TDLIB_ADAPTER.md#rete-e-permesso-di-scrittura)).

## Controllo dell'archivio

Aggiunto con la #124 (`crates/app/src/recovery/checks.rs`, `crates/catalog/src/checks.rs`, migrazione 0022). Legge soltanto: non invia, non cancella e non ripara nulla su Telegram.

- **Elenco**: il controllo del catalogo.
- **Presenza**: `getMessage` risponde dalla memoria locale di TDLib, quindi non vede un documento cancellato mentre GramVault era chiuso (provato il 27 dicembre 2026). Si usa `getChatSparseMessagePositions`, che chiede sempre al server. L'elenco è completo fino al limite richiesto, oltre è un campione: chi non compare viene chiesto per nome prima di essere dato per mancante. Si parte dai più recenti, perché ogni risposta nomina documenti più vecchi, ancora da controllare. Senza risposta il file resta «non controllato», mai «mancante».
- **Contenuto**: un documento alla volta, scaricato da capo, confrontato per dimensione e SHA-256 e poi cancellato. Una differenza si rilegge una seconda volta prima di dire «danneggiato»; un documento di dimensione diversa da quella attesa lo è già dal controllo rapido. Una copia che non si riesce a leggere resta da controllare. Lascia la precedenza ai trasferimenti dell'utente. Interrotto, riprende con «Controlla» dai file non ancora verificati.

Un file conta una volta sola con tutte le sue versioni, cestino compreso. Gli esiti restano su questo PC: dopo una ricostruzione si riparte da «Mai controllato». Il controllo automatico è quello rapido, ogni 7 o 30 giorni con GramVault aperto, spento finché non lo si sceglie; se non riesce ritenta dopo 15 minuti. Fermato a mano, il controllo automatico non riparte per 24 ore o fino al prossimo avvio. Una cancellazione fatta da un altro dispositivo mentre GramVault è aperto si segna appena il canale la conferma.
