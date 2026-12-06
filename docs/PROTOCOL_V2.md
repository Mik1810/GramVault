# GramVault — protocollo v2 (archivi cifrati)

Specifica di C1 in #90, dalle decisioni del 5 e 6 dicembre 2026 ([studio](ENCRYPTION.md)). Il v2 è il formato degli **archivi cifrati**. Ha lo stesso modello del [v1](PROTOCOL_V1.md): un solo writer, catena di eventi con hash, checkpoint, scoperta dei documenti dalle didascalie. Le differenze sono la cifratura di tutti i documenti tranne il bootstrap, i nomi opachi e le didascalie `GV2`. Un archivio nasce v1 o v2 e resta tale (D1).

Implementazione di riferimento: `crates/protocol` (`crypto.rs` per la cifratura, `caption.rs` per `GV2`, i tipi del v1 con i campi v2). Fixture in [tests/fixtures/protocol/v2](../tests/fixtures/protocol/v2).

## 1. Cifratura

- **Formato:** [age v1](https://age-encryption.org/v1), file binari (non armored), con il crate `age` =0.13.0 senza feature predefinite.
- **Identità dell'archivio:** chiave age post-quantum ibrida `mlkem768x25519` (ML-KEM-768 + X25519 con HPKE), generata a caso alla creazione. La sua forma testuale, `AGE-SECRET-KEY-PQ-1…`, è la **chiave di recupero** (D2). Il destinatario si ricava dall'identità e non viaggia nel canale.
- **Documenti cifrati per l'identità:** documento dati, parti di un file (ognuna un file age a sé, sezione 4), eventi, parti e root dei checkpoint.
- **Documento chiave:** l'identità cifrata con la password dell'utente (destinatario age `scrypt`), sezione 5.
- **Algoritmi effettivi** (quelli di age): contenuto in ChaCha20-Poly1305 a blocchi da 64 KiB con chiave del file derivata con HKDF-SHA-256; intestazione autenticata con HMAC-SHA-256; chiave del file avvolta con HPKE `mlkem768x25519` o con scrypt. L'ibrido resta sicuro finché regge almeno una delle due parti. X25519 da sola (feature `legacy` del crate) non si usa.
- **Lettura:** prima il limite sulla dimensione del documento cifrato, poi la decifrazione a flusso con un limite sul testo in chiaro, poi il parser rigoroso del v1 sul chiaro. Un documento che non si decifra con l'identità dell'archivio è **non valido**, non "versione sconosciuta". Per il documento chiave il lettore accetta solo il fattore di lavoro scrypt massimo predefinito di age, così un documento ostile non lo blocca.

## 2. Documenti, didascalie e nomi

| Documento | Contenuto | Didascalia | Nome su Telegram |
| --- | --- | --- | --- |
| Bootstrap | JSON in chiaro | `GV2 BOOTSTRAP vault=<uuid>` | `gramvault-bootstrap.json` |
| Chiave | identità cifrata con la password | `GV2 KEY vault=<uuid> key=<uuid>` | `<key>.age` |
| Dati | file cifrato per l'identità | `GV2 DATA vault=<uuid> op=<uuid> blob=<uuid>` | `<blob>.age` |
| Dati, parte | un pezzo del file, cifrato da solo | `GV2 DATA vault=<uuid> op=<uuid> blob=<uuid> part=<n>` | `<blob>.001.age`… |
| Evento | JSON dell'evento cifrato | `GV2 EVENT vault=<uuid> op=<uuid> seq=<n>` | `<event_id>.age` |
| Parte di checkpoint | JSONL cifrato | `GV2 CHECKPOINT_PART vault=<uuid> cp=<uuid> part=<n>` | `<cp>.<n>.age` |
| Root di checkpoint | JSON cifrato | `GV2 CHECKPOINT vault=<uuid> cp=<uuid>` | `<cp>.age` |

La grammatica delle didascalie è quella del v1 (sezione 12.5), con `GV2` e il tipo `KEY` in più; `part=` vale 1–999 per i dati e da 0 per i checkpoint. Come nel v1, didascalia e nome non sono autorità: il documento si scarica e si valida. Un nome opaco (D4) non rivela il nome del file. Senza GramVault un documento dati si decifra con la chiave di recupero e lo strumento `age` (rage 0.13 o successivo); le parti di un file (`<blob>.001.age`, `.002.age`…) si decifrano una per una e i risultati si uniscono in ordine.

## 3. Bootstrap v2

`{"protocol_version":2,"vault_id","root_node_id","writer_id","normalization_version":1,"created_at","policy":{"max_depth","max_name_utf8_bytes"},"encryption":{"format":"age-v1","recipient_type":"mlkem768x25519","recipient_sha256"}}`

- Resta in chiaro, perché serve a riconoscere l'archivio e a sapere che è cifrato prima di avere la chiave. Contiene solo identificativi casuali e parametri.
- `recipient_sha256` è lo SHA-256 della forma testuale del destinatario (`age1pq1…`). Serve a verificare che una chiave di recupero o un documento chiave appartengano a questo archivio, prima di usarli; non rivela nulla del contenuto.
- `encryption` è obbligatorio nel v2 e vietato nel v1. `genesis_hash = SHA256(bytes)` come nel v1.

## 4. Eventi

- Il documento è il file age del JSON dell'evento: lo schema è quello del v1 (sezione 12.4) con `protocol_version: 2`, gli stessi tipi (compresi `file_create_parts` e `file_version_add_parts`) e le stesse regole.
- **Catena:** `event_hash = SHA256(byte cifrati del documento)`; il `prev_event_hash` nel chiaro è l'hash cifrato dell'evento precedente, o `genesis_hash`. Il producer cifra una volta e salva i byte cifrati prima dell'invio; un nuovo tentativo invia gli stessi byte, come nel v1.
- **Riferimento al blob:** `size` e `sha256` restano quelli del file **in chiaro**: servono alla deduplicazione e alla verifica dopo la decifrazione, e Telegram non li vede perché l'evento è cifrato. Nel v2 i blob nuovi aggiungono `stored`, dimensione e SHA-256 del **file cifrato** come sta sul canale:
  - `{"new":{"blob_id","size","sha256","stored":{"size","sha256"},"remote"}}`;
  - `{"new_parts":{"blob_id","size","sha256","parts":[{"size","sha256","stored":{"size","sha256"},"remote"}]}}`: ogni parte è un pezzo del file **in chiaro** (`size`, `sha256`) cifrato da solo in un file age suo (`stored`). Le dimensioni in chiaro delle parti sommate valgono `size`, come nel v1; `stored` non c'è al livello del blob, perché non esiste un file cifrato intero.
  - `existing` non cambia. `stored` è obbligatorio nel v2 per `new` e per ogni parte di `new_parts`, vietato nel v1.
- **Parti cifrate una per una** (correzione del 6 dicembre: la prima stesura cifrava il file intero in un solo flusso e poi lo tagliava). age sceglie a caso la chiave di ogni file, quindi un pezzo di un flusso unico non si può ricifrare uguale dopo un riavvio; e preparare il flusso intero chiederebbe uno spazio temporaneo grande quanto il file. Con una parte per file age:
  - lo staging tiene una parte alla volta, come per i file a parti del v1;
  - dopo un riavvio si riprende dalla prima parte non confermata: una parte non ancora sul canale si ricifra e si invia intera, una confermata resta com'è;
  - ogni parte è autenticata da sola e si verifica (`stored`) prima di decifrarla;
  - a mano si decifra ogni parte e si uniscono i chiari in ordine.
- **Soglia delle parti:** un file va in parti quando il suo file cifrato intero supererebbe il limite di un documento, perché il cifrato è un po' più grande del chiaro (16 byte ogni 64 KiB più l'intestazione). Ogni parte cifrata deve stare in un documento: `stored.size` al massimo 4000 MiB.
- **Limiti:** il chiaro dell'evento ha i limiti del v1 (1 MiB, profondità 8, array di 999 elementi); il documento cifrato al massimo 1 MiB più 64 KiB.

## 5. Documento chiave

Chiaro: `{"key_version":1,"vault_id","key_id","created_at","identity"}`, al massimo 4 KiB; `identity` è la chiave di recupero. Il documento è il file age di quel JSON cifrato con la password (scrypt).

- È valido se `vault_id` è quello dell'archivio, `key_id` quello della didascalia e il destinatario dell'identità ha lo SHA-256 `recipient_sha256` del bootstrap.
- Su un PC nuovo GramVault prova i documenti chiave dal più recente con la password; in alternativa l'utente inserisce la chiave di recupero, verificata allo stesso modo (D3).
- **Cambio password:** un nuovo documento chiave per la stessa identità, poi la cancellazione dei precedenti dal canale. Limite: chi avesse copiato un vecchio documento chiave e conoscesse la vecchia password aprirebbe ancora l'archivio. Cambiare password non cambia la chiave; per sostituirla serve un archivio nuovo (export e nuovo caricamento), perché con age cambiare l'identità vuol dire riscrivere l'intestazione di ogni documento.

## 6. Checkpoint

- Root e parti sono i file age dei rispettivi chiari, con lo schema del v1 (sezione 12.6), `protocol_version: 2` e `checkpoint_version: 1`. I riferimenti alle parti nel root (`size`, `sha256`) riguardano i **byte cifrati** dei documenti parte: si verificano prima di decifrare.
- Il record `blob` aggiunge `stored_size` e `stored_sha256`, entrambi o nessuno, vietati nel v1. Nel v2 un blob intero li ha (il suo documento cifrato); un blob a parti no. `remote_object` non cambia.
- Il record `blob_part` tiene `size` e `sha256` del pezzo in chiaro e aggiunge `stored_size` e `stored_sha256` del suo file age (obbligatori nel v2, vietati nel v1; `stored_size` al massimo 4000 MiB).
- Il crate valida ogni record da solo. Il ripristino nel catalogo (C2) controlla anche che un blob v2 senza `stored_*` abbia le sue parti.

## 7. Cosa resta visibile su Telegram

Che il canale è un archivio GramVault cifrato; il tipo di ogni documento e gli identificativi casuali delle didascalie (archivio, operazione, blob, numero dell'evento, parte); il numero di documenti e di parti; la dimensione di ogni documento, quasi uguale a quella reale (D8: nessun riempimento); gli orari; il tipo di chiave e l'impronta del destinatario nel bootstrap. Non sono visibili nomi, cartelle, versioni, cestino, SHA-256 dei contenuti né il contenuto dei file.

## 8. Compatibilità

- GramVault fino alla 1.2.0 classifica le didascalie `GV2` come versione sconosciuta e non apre un archivio v2: la scansione del canale si ferma e la finestra dice che l'archivio "non è verificabile". Dalla versione successiva una didascalia di un protocollo più recente ferma la scansione con `archive_newer`: "questo canale contiene un archivio di una versione più recente di GramVault: aggiornalo per aprirlo". Vale per `GV2` finché l'app non legge gli archivi cifrati (C2), poi per `GV3` e oltre.
- Il crate tiene separati i due mondi: `Caption::classify` e i `parse` del v1 rifiutano il v2 come versione sconosciuta; il v2 si legge solo con `Caption::classify_v2`, `ValidatedBootstrap::parse_any` e le funzioni `open` con la chiave dell'archivio.
- Le versioni che conoscono il v2 leggono anche gli archivi v1, che non cambiano.
- Le fixture v2 usano un'identità e una password **sintetiche**, solo per i test. I documenti cifrati non si possono rigenerare uguali, perché age usa chiavi di file casuali: si generano una volta e il test verifica che si decifrino nei chiari attesi e che la catena degli hash torni.

## 9. Fuori da C1

Creazione di un archivio cifrato, copia locale protetta della chiave, invio e download cifrati (anche a parti), PC nuovo e cambio password sono C2; le verifiche su chiavi sbagliate, documenti corrotti o troncati e la guida sono C3.
