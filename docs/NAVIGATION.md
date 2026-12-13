# Navigazione e ricerca del catalogo — GV-08

Le API della #9 interrogano esclusivamente SQLite tramite il catalog actor. Non inviano, modificano o cancellano messaggi Telegram. La disponibilità remota restituita è quella delle osservazioni memorizzate, non una nuova verifica del server.

## Elenco di una cartella

`CatalogHandle::children(ChildrenQuery, Option<PageCursor>)` restituisce una `CatalogPage`. La prima richiesta usa cursore `None`; la successiva riutilizza la stessa query e `page.next`. Le cartelle vengono prima dei file, per nome. I file si ordinano per nome (`name_key COLLATE BINARY`, poi `node_id` binario), per tipo, per dimensione o per data di caricamento, nei due versi; a parità di valore decidono nome e `node_id`. Ogni ordine ha un indice parziale: `ix_nodes_children_dirs` per le cartelle, `ix_nodes_children_type` (schema 10), `ix_nodes_children_size` e `ix_nodes_children_uploaded` (schema 11) sulle copie `sort_size` e `sort_uploaded` della versione corrente, mantenute da trigger. Una pagina costa 1–2 ms anche in una cartella da 100.000 file ([GV-26](validation/GV-26.md)). Non vengono inventati UUID minimi o usati OFFSET.

`PageSize` accetta 1–1000 elementi, predefinito 200. La SELECT legge al massimo `limit+1` righe per determinare se esiste una pagina successiva. Al chiamante arrivano al massimo `limit` righe; un `next=None` indica la fine. Non si esegue COUNT(*) a ogni pagina.

La query include vault, genitore, visibilità (`Active`, `Trashed`, `All`) e tipo (`Any`, `Files`, `Directories`). Questi filtri riguardano il flag del singolo nodo: non trasformano una ricerca globale in un controllo ricorsivo sulla visibilità degli antenati. La root è esclusa dalla ricerca e non compare tra i propri figli.

Esempio dentro un contesto async che possiede il handle e gli ID:

```rust
use gramvault_catalog::queries::{children::ChildrenQuery, PageSize};

let mut query = ChildrenQuery::new(vault_id, folder_id);
query.limit = PageSize::new(200)?;
let first = handle.children(query.clone(), None).await?;
if let Some(cursor) = first.next {
    let second = handle.children(query, Some(cursor)).await?;
    // Mostrare second.items senza ricaricare la prima pagina.
}
```

Il join raggiunge solo la versione corrente e il relativo blob: dimensione e SHA-256 non vengono duplicati sulla tabella nodes. Un aggregato correlato delle copie remote impedisce di moltiplicare le righe del nodo. Priorità dello stato osservato: available, unknown, inaccessible, missing; nessuna osservazione significa unknown. Le directory hanno dimensione/versione/stato file assenti. Nessun payload utente viene letto.

## Invalidazione coerente

Il cursore è opaco, clonabile e valido solo durante la vita del catalog actor. Contiene la query completa, l'ultimo nome normalizzato/ID e uno snapshot composto da identità del worker, generazione locale, head_seq e head_hash. Cambiare vault, cartella, filtro o page size restituisce `InvalidCursor`. Una mutazione successiva o un riavvio restituisce `StaleCursor`.

Quando riceve `StaleCursor`, il chiamante deve scartare pagine e cursore della vista e richiedere la prima pagina. Non deve appendere silenziosamente una pagina appartenente a un nuovo snapshot. Ogni richiesta legge generazione, head e righe nella stessa transazione SQLite.

La migrazione **0003_navigation.sql** aggiunge un contatore persistente e trigger su INSERT/UPDATE/DELETE di vaults, nodes, versions, blobs e remote_objects. Il contatore avanza nella medesima transazione, anche per scritture da un'altra connessione; un rollback non invalida la vista. L'invalidazione è conservativa e globale al database, anche se cambia un altro vault. Al limite INTEGER la scrittura fallisce invece di riutilizzare una generazione. Le prime due migrazioni pubblicate rimangono immutate e l'upgrade v2→v3 passa dal backup API esistente.

Gli indici attivi sono riusati; due indici BINARY aggiuntivi coprono anche le viste All/Trashed. Il predicato keyset lascia le colonne della tupla senza espressioni aggiuntive: la collation è già BINARY nello schema. EXPLAIN verifica sia l'ordine senza sort temporaneo sia il vincolo di range sulla chiave, per evitare una scansione ripetuta dall'inizio della cartella.

## Ricerca per prefisso

`CatalogHandle::search(SearchQuery, Option<PageCursor>)` cerca in tutto il vault. `SearchPrefix::new` limita l'input a 1024 byte e lo piega come la chiave di ricerca dei nomi dello schema 17: NFD, case folding Unicode 17 completo, NFC. Non applica i divieti dei nomi completi a una stringa parziale. L'input vuoto cerca tutti i nodi non-root, sempre paginati. Un catalogo con schema precedente al 17, aperto in sola lettura prima della migrazione, usa ancora la chiave v1 dei nomi (NFC → lowercase contestuale → NFC).

Il range è `search_key >= lower AND search_key < upper`, entrambi BINARY. `upper` incrementa l'ultimo scalar Unicode incrementabile, salta i surrogate e tronca il suffisso; se non esiste, il limite superiore viene omesso. Esempi: `a + U+10FFFF → b`, `U+D7FF → U+E000`, solo U+10FFFF → nessun upper bound. `%` e `_` rimangono caratteri letterali: non si usa LIKE.

La corrispondenza è sulla chiave piegata: `strasse` trova `Straße`, mentre `cafe` e `café` restano testi diversi. Non è una ricerca per parole, traslitterazione o equivalenza fonetica.

## Ricerca dentro il nome

Con `SearchQuery::inside`, che la finestra usa per ogni ricerca, la lista continua con i nomi che contengono il testo dopo il primo carattere: `instr(search_key, testo) > 1`, letterale come il prefisso. Prima vengono tutti i nomi che iniziano con il testo, poi gli altri, ciascun gruppo in ordine di chiave. `CatalogPage::inside_from` indica la prima voce del secondo gruppo nella pagina, e il cursore ricorda quale dei due intervalli sta percorrendo. Un cursore dell'altra modalità restituisce `InvalidCursor`.

Il secondo gruppo legge l'indice di ricerca in ordine e si ferma a pagina piena: non c'è un indice aggiuntivo. Le misure e il confronto con un indice FTS5 trigram sono in [GV-26](validation/GV-26.md#ricerca-dentro-il-nome-feat-01-11-dicembre): fino a 100.000 nodi la ricerca resta sotto 12 ms. Per evidenziare il testo trovato, `search_key::find` riporta la corrispondenza sui caratteri del nome originale, con i segni combinanti; se la piegatura non si divide carattere per carattere, il nome compare senza evidenziazione.

## Debounce e cancellazione logica

`gramvault_app::search::SearchController` è un controller per singola vista, riutilizzabile dalla futura GUI:

1. `schedule(query)` produce un `SearchTicket` e invalida quelli precedenti.
2. `execute(ticket.clone(), None)` attende 250 ms prima della prima query.
3. Per la pagina seguente usare lo stesso ticket e il cursore ricevuto: nessun nuovo debounce.
4. Input sostituito o `cancel()` rendono il completamento `Superseded`. La verifica avviene prima del timer, prima dell'invio e dopo la risposta.
5. Prima di applicare risultati conservati al rendering, controllare `is_current(result.generation)`; la GUI futura non deve mostrare risultati di input ormai sostituiti.

La cancellazione è logica: non interrompe la connessione SQL condivisa con le altre richieste. Una query già inviata resta limitata alla pagina e il suo risultato obsoleto viene scartato. Le viste indipendenti devono avere controller distinti.

## Breadcrumb

`CatalogHandle::breadcrumb(vault_id, node_id)` restituisce root → nodo selezionato, con lo stesso snapshot. Effettua lookup per PK dei genitori, verifica che gli antenati siano directory e rileva nodi mancanti, cicli e superamento della profondità consentita. Il nodo selezionato può essere un file; i flag di cestino rimangono visibili nei dati.

La cache LRU contiene al massimo 128 percorsi, ciascuno limitato dalla policy di profondità (massimo 256 più root). Ogni modifica rilevante invalida le generazioni precedenti: rinominare o spostare un antenato non lascia breadcrumb vecchi. Non è una cache dell'intero albero.

## Promozione

La #9 è stata promossa su main nella PR #44 dopo l'autorizzazione dell'utente e le verifiche Windows/Linux. Non sono stati creati elementi Telegram da ripulire durante queste prove locali.
