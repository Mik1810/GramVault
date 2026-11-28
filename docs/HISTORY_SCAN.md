# Scansione della history e osservazioni remote — GV-19 / #20

Codice: `crates/app/src/recovery/history.rs`, `crates/catalog/src/history.rs` (tabelle `scan_state` e `observations` della migrazione 0002, buffer `replay_candidates` della 0005).

## Scansione

1. **Limite superiore**: all'inizio di una generazione il messaggio più recente fissa il limite della scansione. I messaggi arrivati dopo restano per il catch-up successivo, cioè una nuova generazione.
2. **Pagine**: le pagine arrivano dalla più recente e hanno al massimo 100 messaggi. Una pagina corta non vuol dire che la history è finita. Le sovrapposizioni e i messaggi oltre il limite vengono scartati, e il cursore è il messaggio più vecchio ricevuto.
3. **Persistenza**: osservazioni e cursore vengono salvati nella stessa transazione. Il cursore si muove solo verso messaggi più vecchi e solo nella generazione corrente, quindi un crash non fa saltare nessuna pagina e la scansione riprende dal cursore salvato.
4. **Esiti**:
   - `Complete`: l'API non restituisce messaggi più vecchi. Descrive solo ciò che l'API ha restituito: la completezza della catena si verifica a parte, tramite `seq` e hash.
   - `Partial`: il budget di pagine è esaurito.
   - `NoProgress`: una pagina contiene solo messaggi già registrati. Non è un successo e va ritentata o diagnosticata.
5. **Classificazione**: ogni messaggio viene classificato dalla caption, senza scaricare nulla. Le categorie sono `external` (documenti da organizzare), `invalid` (marker malformati o di un altro vault), `unknown` (versione futura), `bootstrap`, `data`, `event`, `checkpoint_part` e `checkpoint`. Le osservazioni non modificano il catalogo.

## Replay

- `replay` scarica solo i documenti degli eventi osservati, entro il limite di 1 MiB dei documenti di controllo, dal più vecchio al più recente. I documenti dati non vengono scaricati per ricostruire le cartelle.
- Il reducer applica gli eventi in ordine di `seq`. Un evento successivo resta nel buffer finché non arriva quello mancante; il buffer è limitato a 128 eventi e 16 MiB. Un evento che non entra nel buffer resta `unvalidated` e viene ritentato al passaggio successivo.
- Ogni osservazione viene marcata `valid`, `invalid`, `unknown_protocol` o `conflict`. Un documento con la caption di un evento ma con byte non validi non modifica il catalogo.
- I documenti esterni restano osservazioni "da organizzare". Importarne uno sarà un'azione esplicita che lo scarica, ne calcola l'hash e genera un evento normale.

## Lookup diretto

`lookup` legge un riferimento noto, come bootstrap, checkpoint o parte, anche se è fuori dalla paginazione. Distingue `Found`, `Missing`, `Denied` e `Unavailable`. Un errore transitorio non viene mai interpretato come eliminazione. Un riferimento in un'altra chat viene rifiutato.

## Da fare

- Collegare la scansione al runtime e alla selezione del vault su un PC nuovo (#5, #23).
- Usare la ricerca TDLib per accelerare la discovery, sempre con la scansione completa come ripiego.
- Fare una prova sul canale reale con l'adattatore TDLib.

## Adattatore TDLib

`TdDocuments` implementa `RemoteBackend`:
- `history_page` usa `getChatHistory` con `offset` 0, che include anche il messaggio del cursore. Lo scanner lo scarta come sovrapposizione e segnala `NoProgress` se non arriva nulla di più vecchio.
- `fetch_message` usa `getMessage` e restituisce `Missing` quando TDLib risponde che il messaggio non esiste, distinguendolo dagli errori transitori.
- `download_document` rilegge il messaggio, rispetta il limite di byte, lascia scaricare TDLib e copia il file in un file nuovo ed esclusivo.
- Vengono osservati solo messaggi confermati della chat del vault; i contenuti che non sono documenti (per esempio la creazione del canale) compaiono con caption vuota.
- `observe_updates` è vuoto, perché TDLib invia gli aggiornamenti alla `LiveSession`. `cancel` non dichiara mai una rimozione che non può dimostrare.
- Collegare il restore dal checkpoint di #21.
