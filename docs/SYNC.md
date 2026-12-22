# Cartelle sincronizzate (#96)

Note per chi sviluppa. Il comportamento visto dall'utente è nella guida: [Sync a folder](../site/guide/sync.md).

Passo 1, «Sincronizza ora»: una cartella del PC viene copiata in una cartella dell'archivio, solo su richiesta e solo dopo un'anteprima. Non cancella nulla, né sul PC né nell'archivio.

## Dove sta il codice

| Parte | File |
| --- | --- |
| Stato locale e cartelle ammesse | `crates/app/src/sync/state.rs` |
| Scansione e confronto (piano) | `crates/app/src/sync/plan.rs` |
| Blocco applicato e «Stop» | `crates/app/src/sync/apply.rs` |
| Avanzamento di un'esecuzione | `crates/app/src/sync/run.rs` |
| Lettura di albero, cestino e operazioni in corso | `crates/catalog/src/queries/sync.rs` |
| Ciclo e comandi desktop | `apps/desktop/src/sync.rs`, `ipc.rs` |
| Interfaccia | `apps/desktop/frontend/SyncSettings.tsx`, `sync.ts` |

## Regole

- **La verità è l'archivio.** Ogni file si confronta con quello allo stesso percorso nella destinazione: manca → nuovo; dimensione o SHA-256 diversi → modificato; uguale → niente. Lo SHA-256 si calcola solo se il file archivio ha la stessa dimensione.
- **Si applica solo ciò che è stato mostrato.** Ogni voce ricorda nodo, revisione e catena di cartelle viste nell'anteprima; se qualcosa è cambiato, la voce è saltata. La nuova versione usa la revisione dell'anteprima.
- **Il PC vince** solo sui file mostrati come «modificato» e confermati.
- **Niente doppi invii.** Le operazioni in corso si leggono dal catalogo alla scansione e prima di ogni blocco.
- **Saltati con il motivo:** collegamenti, file solo online, oltre `MAX_FILE_BYTES`, nomi non validi, illeggibili, due nomi che per l'archivio sono uno, file contro cartella. Temporanei, nascosti e di sistema sono ignorati senza elenco.
- **Cartelle vietate:** collegamenti, cartelle di GramVault (dati e cartella di Esplora file) e cartelle già sincronizzate, comprese quelle contenute o contenenti.
- **Percorsi:** la cartella si salva senza il prefisso `\\?\` di Windows.

## Stato locale

Accanto al catalogo dell'archivio, fuori dal database perché ricostruzione e riallineamento lo sostituiscono intero:

- `sync.json`: cartelle, destinazione (`NodeId`), data e conteggi dell'ultima esecuzione completata;
- `sync-cache.json`: `percorso → (dimensione, data, SHA-256)`.

Perderli costa le impostazioni e una rilettura dei file. Gli id dell'esecuzione in corso stanno in memoria: chiudendo l'app, il resto passa alla sincronizzazione successiva.

## Esecuzione e «Stop»

Il ciclo sta nel processo desktop e invia un blocco alla volta al driver. In volo ci sono al massimo **8 operazioni** (`OUTSTANDING`): un file accodato passa quasi subito in invio, e «Stop» annulla solo ciò che è in `Queued` o `Preparing`, quindi la finestra è ciò che finisce comunque dopo «Stop». Con 300 operazioni in volo, nell'app vera «Stop» non fermava nulla.

L'avanzamento conta i file confermati nell'archivio, non quelli ancora in invio.

«Riprova» di una nuova versione fallita è ammessa solo se la revisione del nodo è quella di allora e nessun'altra modifica è in corso.

## Limiti

- Un file sostituito con un altro di pari dimensione e pari data risulta invariato.
- Se un file cambia tra la conferma e l'invio, parte il contenuto più recente.
- L'esclusione dei file solo online vale alla scansione e all'accodamento: se OneDrive libera un file già in coda, viene riscaricato per inviarlo.
- Una nuova versione annullata mentre era in invio, con esito ignoto, può restare in attesa prima di poter essere ripetuta (come per i file nuovi).

## Fuori dal passo 1

Sincronizzazione automatica, rinomine, esclusioni personalizzate, risoluzione dei file saltati, recupero delle versioni precedenti.
