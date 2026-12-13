# Import ed export di cartelle — GV-18 / #19

Codice: `crates/app/src/folders/{import,export,paths}.rs`, `crates/catalog/src/export.rs`, `crates/catalog/src/jobs.rs`.

## Import

- **Scansione**: `ImportService::import_folder` legge una cartella alla volta, ordinata per nome, senza accumulare l'intero albero. Gli elementi scoperti vengono registrati come `job_items` del job `import`, in lotti di 256.
- **Elementi saltati**: link simbolici e junction (i reparse point che rimandano a un altro percorso) non vengono seguiti e diventano elementi `skipped` con motivo (`link`). Gli altri reparse point di Windows contengono i propri dati e valgono come file e cartelle normali: per esempio i file di OneDrive e le cartelle di GramVault in Esplora file. Lo stesso vale per nomi non validi (`invalid_name`), permesso negato (`denied`), file sparito (`vanished`), file troppo grande (`too_large`) e tipi non regolari (`not_regular`). Le modifiche durante la lettura vengono rilevate dallo staging (GV-13) e fanno fallire solo quell'elemento.
- **Ordine**: ogni cartella e ogni file dipende dall'operazione della cartella genitore. Lo scheduler mette in attesa gli elementi finché il genitore non viene committato, senza serializzare tutti i byte in un unico task.
- **Ripresa senza duplicati**: gli ID di nodo, versione, blob e operazione derivano dal job e dal percorso relativo. `resume` riscansiona la stessa sorgente: le intenzioni sono identiche e il catalogo le accetta una volta sola, e gli elementi già registrati restano invariati. Reimportare una cartella cambiata è un nuovo job.
- **Riepilogo**: `summary` conta completati, in attesa, saltati, falliti e annullati, e chiude il job quando non resta nulla in attesa. `cancel` annulla gli elementi non ancora confermati. Quelli già committati restano nell'archivio.

## Export indipendente

- **Snapshot**: viene catturato in un'unica transazione di lettura, che scrive su un file JSONL temporaneo la head e il sottoalbero attivo, genitori prima dei figli, con versione, blob, dimensione e SHA-256. La transazione si chiude prima di qualsiasi download o scrittura, quindi il catalogo vivo non trattiene il WAL durante la parte lunga.
- **Cartella di destinazione**: `export_folder` crea una cartella nuova dentro la destinazione. Una cartella esistente con lo stesso nome non viene mai riusata: viene scelto `nome (n)`. Ogni cartella viene creata in modo esclusivo sotto un genitore verificato come cartella vera, non come link.
- **File**: ogni file viene ricomposto e verificato nella cartella di destinazione (GV-16, [download](CACHE.md)), poi prende il suo nome con un rename che non sovrascrive.
- **Nomi**: la mappatura per Windows è deterministica (`paths.rs`). I caratteri vietati e il punto o lo spazio finale diventano `_`, i nomi di dispositivo ricevono il prefisso `_` e le collisioni case-insensitive ricevono `nome (n).ext` nell'ordine dello snapshot. Se questi adattamenti superano 255 byte, la mappatura accorcia il nome locale su un confine UTF-8. Conserva il suffisso e, quando entra, l'estensione. Il nome del manifest è riservato.
- **Percorsi**: i percorsi relativi nascono solo da componenti validati. Un errore di scrittura viene riportato sul singolo elemento e il resto del job continua.
- **Manifest**: `gramvault-export.json`, versione 1, contiene vault, radice, head, e per ogni elemento il percorso effettivo, il nome logico se diverso, gli ID, la dimensione, lo SHA-256 e l'esito (`ok`, `missing`, `denied`, `offline`, `hash_failed`, `write_failed`, `cancelled`, `pending`), più un riepilogo e il flag `complete`. Viene scritto in streaming e pubblicato per ultimo. `pending` compare solo negli export dell'app desktop, che non aspettano TDLib: un file ancora in download (e quelli dopo di lui) resta in attesa, TDLib scarica un file alla volta e il driver riprende l'export nella stessa cartella finché non resta nulla in attesa. Un export completo non contiene mai `pending`; uno interrotto si riprende come gli altri. Non contiene credenziali, sessione, staging né intenzioni pendenti.
- **Verifica offline**: `verify_export` controlla cartelle, file, dimensioni e hash usando solo il manifest e il disco, senza SQLite né Telegram, ed elenca gli elementi da riprendere.

## Versioni conservate

Per impostazione predefinita l'export contiene solo le versioni correnti. Con `export_folder_with` e `ExportOptions { include_older: true }`, lo snapshot elenca per ogni file anche le versioni precedenti, dalla più vecchia. Ognuna viene scritta accanto al file come `nome (versione n).ext`, con n = 1 per la più vecchia. Il nome passa dalla stessa mappatura per Windows, quindi non può sovrascrivere un altro elemento. Nel manifest queste voci hanno tipo `version`, l'ID del nodo e quello della versione, e la verifica offline le controlla come i file.

## Ripresa

`resume_export` riprende un export parziale nella stessa cartella, partendo dal suo manifest. Rifà solo gli elementi non riusciti, nell'ordine del manifest (le cartelle prima del loro contenuto). Un elemento già presente con il tipo e i byte attesi viene contato come completato. Gli elementi finiti non vengono toccati e un file comparso nel frattempo non viene mai sovrascritto: resta segnato come non riuscito. Il manifest viene sostituito in modo atomico. La head registrata resta la stessa, perché i blob sono immutabili.

## Da fare
- Fare una prova su Windows reale con nomi riservati, percorsi lunghi e file bloccati, nella CI Windows o in Sandbox (#26).
- Usare un backup SQLite verso un database temporaneo per cataloghi molto grandi, se le misure di #27 lo richiedono.
- Collegare l'import alla GUI e al runtime (#24).
