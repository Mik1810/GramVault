# Riconciliazione e modifiche esterne — GV-21 / #22

Codice: `crates/app/src/recovery/reconcile.rs`, conteggi del report in `crates/catalog/src/content.rs`.

`Reconciler::reconcile` viene eseguito all'avvio o alla riconnessione. Che un evento arrivi dall'invio locale o dalla history, conta come commit solo quando è confermato e applicato dal reducer.

## Passaggi

1. **Invii incerti**: le operazioni con dati o evento dall'esito incerto vengono riprese. Se la ricevuta confermata viene trovata, l'operazione prosegue o si completa con lo stesso `operation_id`. Altrimenti resta ambigua, senza reinvii alla cieca e senza assegnare nuove `seq`.
2. **Dati senza evento**: un'operazione con i dati confermati resta `ready_to_commit`, e sarà il committer a congelare l'evento se l'intenzione è ancora valida.
3. **History**: la scansione incrementale (GV-19) riprende dal cursore, e il replay applica gli eventi confermati ma non ancora applicati. Un evento con lo stesso ID ma hash diverso è un fork: il vault passa in sola lettura e l'hash autorevole non viene mai riscritto.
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

## Da fare

- Collegare il runtime (#23): avviare il passaggio all'avvio e alla riconnessione, inoltrare `updateDeleteMessages`, sospendere lo scheduler con `Access::Denied` e mostrare il report nella UI (#24).
- Fare una prova sul canale reale.
