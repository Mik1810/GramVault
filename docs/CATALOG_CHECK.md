# Controllo locale del catalogo e spazio dell'archivio — FEAT-02

Il controllo legge soltanto il catalogo SQLite e i file della cache sul PC: non ripara nulla, non scrive e non contatta Telegram. Le copie sul canale sono giudicate da ciò che il catalogo ha registrato; a leggerle davvero è il [controllo del canale](RECONCILE.md). Codice: `crates/catalog/src/fsck.rs` (catalogo), `crates/app/src/fsck.rs` (cache e JSON).

Entrambi i rapporti richiedono lo schema corrente del catalogo. Un catalogo più vecchio si aggiorna aprendo l'archivio con l'app; la CLI non migra.

## Cosa controlla

| Codice | Gravità | Significato |
| --- | --- | --- |
| `sqlite_integrity` | errore | `PRAGMA integrity_check` non restituisce `ok` |
| `foreign_keys` | errore | righe con chiavi esterne rotte |
| `root` | errore | radice dell'archivio assente o non valida |
| `parent_not_folder` | errore | un elemento ha per genitore un file (un trigger lo impedisce: serve un catalogo danneggiato) |
| `unreachable` | errore | elementi che non si raggiungono dalla radice, per esempio in un ciclo |
| `file_without_version` | errore | file senza la sua versione corrente |
| `parts_numbering` | errore | parti di un file non numerate da 1 senza buchi |
| `parts_size` | errore | parti la cui somma non è la dimensione del contenuto |
| `file_without_copy` | errore | file non vuoto senza nessuna copia utilizzabile: né un documento intero non mancante, né tutte le parti presenti |
| `version_without_copy` | avviso | versione precedente senza copia: non si potrebbe ripristinare |
| `cache_record` | avviso | copia in cache registrata con una dimensione diversa dal contenuto |
| `read_only` | avviso | archivio in sola lettura, con il motivo |
| `event_chain` | errore | eventi applicati non consecutivi o con l'hash del precedente sbagliato |
| `head_mismatch` | errore | l'ultimo evento non è la testa registrata |
| `history_start` | avviso | la storia locale inizia dopo un punto che nessun checkpoint conferma |
| `cache_missing` | avviso | copia verificata in cache sparita dal disco: verrà riscaricata |
| `cache_size` | errore | copia in cache di dimensione sbagliata |
| `cache_hash` | errore | copia in cache con SHA-256 diverso (solo con il controllo profondo) |

Ogni problema riporta quante volte compare e fino a cinque esempi: nomi per file e cartelle, identificativi per i contenuti. Un file vuoto non ha bisogno di una copia. Il rapporto conta anche cartelle, file, versioni, contenuti, eventi e copie in cache controllate.

## Spazio

Per i file fuori dal cestino: numero e dimensione delle versioni correnti, e i contenuti distinti (la differenza è il risparmio della deduplicazione). Poi lo spazio usato solo dal cestino, solo dalle versioni precedenti e dai contenuti che nessuna versione usa più; i documenti sul canale non mancanti, copie doppie comprese, alla dimensione salvata (cifrata negli archivi cifrati); la cache locale e i file più grandi. Un file è nel cestino quando lui o una delle sue cartelle è stato cestinato.

## CLI

La [CLI](WORKSPACE.md#diagnostica-wsl) apre il catalogo in sola lettura, anche con l'app aperta, e stampa JSON. `fsck` esce con errore quando trova almeno un errore.

    gramvault-cli --data-dir ABS_DATA_DIR fsck --account-id ACCOUNT --vault-id VAULT_UUID [--deep]
    gramvault-cli --data-dir ABS_DATA_DIR stats --account-id ACCOUNT --vault-id VAULT_UUID [--top 10]

`--deep` ricalcola lo SHA-256 di ogni copia in cache: può richiedere tempo con una cache grande.

## Nella finestra

In Impostazioni → Manutenzione, «Controlla il catalogo» esegue il controllo senza `--deep` e mostra i problemi uno per riga, gli errori in rosso. La scheda «Spazio dell'archivio» legge il rapporto sullo spazio ogni volta che si aprono le Impostazioni con un archivio aperto e ne mostra solo i file fuori dal cestino e il cestino; il resto è nella CLI. [Guida](../site/guide/settings.md).
