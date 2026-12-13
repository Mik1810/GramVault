# Cifratura lato client e file oltre 2 GB: studio di fattibilità

Studio del 5 dicembre 2026 per le sezioni A e B di #30, che le decisioni del 29 novembre indicano come le prime estensioni dopo la 1.0. Le due si progettano insieme perché cambiano entrambe il formato del contenuto, e i file grandi di un archivio cifrato vanno cifrati anch'essi (decisione del 5 dicembre).

**Esito: fattibile** con librerie consolidate, senza crittografia propria. Richiede un formato nuovo del canale (protocollo v2) accanto al v1, come prevede [COMPATIBILITY.md](COMPATIBILITY.md). Le scelte che spettano al proprietario del progetto sono raccolte nella [sezione 9](#9-decisioni-da-prendere).

**Decisioni del 5 dicembre 2026:**
- I file oltre 2 GB si caricano in **tutti** gli archivi, anche non cifrati e anche quelli v1 esistenti (D6, opzione 3): il formato v1 riceve un nuovo tipo di riferimento al contenuto, "file in parti".
- **Ordine:** prima i file in parti, poi la cifratura. Il riferimento a parti si progetta già perché l'archivio cifrato lo riusi così com'è (il file intero si cifra, poi si taglia nelle stesse parti; corretto il 6 dicembre: ogni parte si cifra da sola, [sezione 4](#4-file-oltre-2-gb)).
- **Numerazione delle parti:** tre cifre da `.001` a `.999`, come 7-Zip e gli altri programmi che dividono i file; con parti da 1900 MB fanno circa 1,85 TB per file. Un file che richiederebbe più di 999 parti si rifiuta con un messaggio chiaro.

**Decisioni del 6 dicembre 2026:** D1, D2, D3, D4, D5, D8 e D9 confermate come proposte nella [sezione 9](#9-decisioni-da-prendere). I file in parti sono usciti con la 1.2.0 (#87); la cifratura prosegue in #90. Lo [spike C0](#10-spike-c0-6-dicembre-2026) porta una correzione: le chiavi sono post-quantum, non X25519. Prima di C2 una seconda: le parti di un file grande si cifrano una per una, così lo spazio temporaneo resta una parte alla volta e un invio interrotto riprende dalla parte successiva ([sezione 4](#4-file-oltre-2-gb)).

## 1. Com'è oggi

| Cosa | Oggi (protocollo v1) |
| --- | --- |
| Contenuto dei file | Documenti Telegram con i byte originali e il **nome originale** del file |
| Nomi, cartelle, versioni | Eventi JSON in chiaro (`file_create`, `node_rename`…) e checkpoint JSONL in chiaro |
| Didascalie | `GV1 DATA vault=… op=… blob=…`, `GV1 EVENT … seq=…`: dicono di che documento si tratta |
| Integrità | SHA-256 dei byte originali nel riferimento al blob; catena di hash degli eventi |
| Deduplicazione | Stesso SHA-256 e dimensione nello stesso archivio = stesso blob |
| File grandi | Un file = un documento, al massimo 2000 MB (`UPLOAD_LIMIT`); lo staging copia il file intero prima di inviarlo |
| Ricostruzione su un PC nuovo | Bootstrap → ultimo checkpoint → eventi successivi |

Telegram vede quindi tutto: contenuti, nomi, struttura delle cartelle. Lo vede anche chiunque ottenga accesso all'account o al canale.

## 2. Modello delle minacce

**Da cosa protegge la cifratura:**
- Telegram e chi accede ai suoi server: nessun contenuto, nome o struttura leggibile.
- Chi ottiene la sessione Telegram o viene aggiunto al canale per errore: vede documenti illeggibili.
- Un archivio esportato o copiato altrove: resta illeggibile senza la chiave.

**Da cosa non protegge:**
- Un PC già compromesso (malware, accesso fisico con la sessione aperta): lì la chiave è in uso.
- L'analisi del traffico: numero di file, dimensioni (quasi esatte), orari e frequenza dei caricamenti restano visibili.
- Il fatto che il canale sia un archivio GramVault: le didascalie restano riconoscibili (sezione 5).
- La perdita della chiave: senza password né chiave di recupero i dati sono **irrecuperabili**, per costruzione.

## 3. Proposta tecnica

### 3.1 Formato: age

Proposta: cifrare ogni documento con il formato **[age](https://age-encryption.org/v1)**, tramite la sua implementazione Rust di riferimento (crate `age`, progetto rage).

- È un formato pubblico, specificato e revisionato, pensato proprio per file: ChaCha20-Poly1305 a blocchi da 64 KiB (costruzione STREAM), con ogni blocco autenticato e la fine del file protetta contro il troncamento.
- Cifra e decifra in streaming: niente file intero in memoria, adatto ai file da molti GB.
- Esiste lo strumento a riga di comando `age`/`rage` per Windows, macOS e Linux: con la chiave di recupero un utente può decifrare i propri file **anche senza GramVault**. È la versione cifrata della "leggibilità senza client" chiesta per i file in parti.
- Nessuna primitiva scelta o combinata a mano da noi.
- Da verificare nello spike: il crate è ancora in versione 0.x. Il formato è stabile e specificato, ma la libreria va fissata a una versione esatta, come le altre dipendenze, e controllata per licenza e dipendenze secondo [DEPENDENCIES.md](DEPENDENCIES.md).

Alternativa considerata: XChaCha20-Poly1305 con lo STREAM di RustCrypto (crate `chacha20poly1305`, `aead::stream`). Va bene per la crittografia, ma il formato del file sarebbe nostro, e non ci sarebbe uno strumento standard per decifrare senza GramVault.

### 3.2 Chiavi

| Livello | Cos'è | Dove sta |
| --- | --- | --- |
| Identità dell'archivio | Chiave age post-quantum ibrida (ML-KEM-768 + X25519, `mlkem768x25519`), generata a caso alla creazione dell'archivio cifrato; ogni documento è cifrato per lei. È il tipo predefinito di age 0.13, dove X25519 è "legacy" (spike C0) | Mai in chiaro sul canale |
| Password | Scelta dall'utente | Solo nella sua testa |
| Documento chiave | L'identità cifrata con la password (destinatario age scrypt, con parametri robusti) | Sul canale, accanto al bootstrap |
| Chiave di recupero | L'identità stessa, in forma testuale (`AGE-SECRET-KEY-PQ-1…`, 77 caratteri), mostrata una volta alla creazione da stampare o salvare | Dove la conserva l'utente |
| Copia locale | L'identità protetta come la sessione: DPAPI su Windows, keyring su Linux. Legata all'archivio e all'impronta del bootstrap; cancellata all'uscita da Telegram (C2, `crates/app/src/archive_key.rs`) | Sul PC, `config/archive-key.protected` nella cartella dell'archivio |

- **Su un PC nuovo** GramVault trova il documento chiave e chiede la password, oppure la chiave di recupero.
- **Cambiare password** si fa da Impostazioni, nella sezione Password dell'archivio cifrato aperto. GramVault pubblica un nuovo documento chiave per la stessa identità, verifica la copia su Telegram e rimuove i precedenti. I file e la chiave di recupero restano utilizzabili come prima. Se l'operazione si interrompe, riprova con la stessa nuova password per riprenderla.
- Chi ha già copiato un vecchio documento chiave e conosce la vecchia password può ancora ricavare l'identità dell'archivio da quella copia. Per sostituire l'identità serve un nuovo archivio cifrato.
- **Password persa ma chiave di recupero conservata**: si entra con la chiave di recupero e si sceglie una password nuova.
- **Entrambe perse**: i dati sono persi. La creazione dell'archivio cifrato lo deve dire con chiarezza e chiedere conferma che la chiave di recupero è stata salvata.

### 3.3 Cosa si cifra

- **Contenuto dei file**: sempre.
- **Eventi e checkpoint**: interi. Così nomi, cartelle, versioni e anche gli SHA-256 del contenuto in chiaro non sono visibili a Telegram.
- **Bootstrap**: resta in chiaro, perché serve a riconoscere l'archivio e a sapere che è cifrato, prima di avere la chiave. Contiene solo identificativi casuali e i parametri del formato.
- **Nome del documento su Telegram**: opaco, per esempio `<id>.age`, al posto del nome originale (decisione D4).
- **Didascalie**: restano brevi e tecniche (`GV2 DATA vault=…`), con identificativi casuali, perché servono a riconoscere i documenti senza scaricarli. Rivelano il tipo di documento, non il contenuto (decisione D5).

### 3.4 Integrità

La cifratura age autentica ogni blocco: un byte cambiato, un blocco tolto o un file troncato fanno fallire la decifrazione. Il catalogo, nell'evento cifrato, tiene lo SHA-256 del contenuto **in chiaro**, che si verifica dopo la decifrazione come oggi. La catena di hash degli eventi resta, calcolata sui byte cifrati dei documenti evento.

## 4. File oltre 2 GB

Proposta, valida per archivi cifrati e no:

- Un file oltre il limite diventa **più documenti** ("parti"), ciascuno sotto il limite di Telegram per un account senza Premium, 2000 MB. Le parti sono da 1900 MB, per stare lontani dal limite. Parti configurabili e più grandi con Premium non si fanno (#88, chiusa il 13 dicembre).
- **Archivio cifrato**: ogni parte è un pezzo del file in chiaro, cifrato **da solo** in un file age (decisione del 6 dicembre, che corregge la prima idea di un flusso unico tagliato in parti). Lo staging tiene una parte alla volta e un invio interrotto riprende dalla parte successiva. Un flusso unico chiederebbe uno staging grande quanto il file (20 GB per un file da 20 GB), oppure di ricominciare da capo dopo un riavvio: age sceglie a caso la chiave di ogni file, quindi un pezzo del flusso non si ricifra uguale. Il costo è un'intestazione per parte, circa 1,7 KB, e una ricomposizione in due passi senza GramVault: decifrare ogni parte con `age -d`, poi unire i risultati in ordine.
- **Archivio non cifrato**: parti dei byte originali, con nomi `nome.ext.001`, `.002`… fino a `.999`. Le tre cifre fisse tengono le parti in ordine anche negli elenchi alfabetici, così si ricompongono con gli strumenti di sistema (`copy /b` su Windows, `cat nome.ext.*` su Linux), e la guida spiegherà come.
- **Negli archivi v1 esistenti** il riferimento a parti è un'estensione del formato v1: le versioni di GramVault precedenti lo vedono come sconosciuto e aprono l'archivio in sola lettura fino a quell'evento. Chi usa l'archivio su più PC li aggiorna tutti.
- Il riferimento al contenuto nell'evento elenca le parti in ordine, con locator, dimensione e SHA-256 di ciascuna, più lo SHA-256 del file completo. Il file diventa disponibile solo quando **tutte** le parti sono confermate.
- **Upload**: niente più copia intera nello staging. Si prepara, si cifra se serve, e si invia **una parte alla volta**; ogni parte confermata resta tale dopo un riavvio, e si riprende dalla successiva.
- **Download, export e apertura da Esplora file**: una parte alla volta in TDLib, ricomposizione su un file temporaneo, decifrazione in streaming, verifica dello SHA-256 completo. Le cartelle in Esplora file funzionano allo stesso modo, ma un file da 10 GB richiede di essere scaricato tutto prima di aprirsi.

## 5. Cosa resta visibile su Telegram

| Visibile | Non visibile (archivio cifrato) |
| --- | --- |
| Che il canale è un archivio GramVault cifrato | Nomi di file e cartelle |
| Numero di documenti e di parti | Struttura delle cartelle |
| Dimensione di ogni documento (quella reale più pochi byte) | Contenuto dei file |
| Orari dei caricamenti | Versioni, cestino, SHA-256 del contenuto |
| Identificativi casuali nelle didascalie | Quale documento appartiene a quale file, salvo dagli identificativi delle didascalie |

Nascondere anche le dimensioni (riempimento a misure fisse) è possibile, ma costa spazio e tempo di caricamento: non lo propongo per la prima versione.

## 6. Deduplicazione

Resta com'è, dentro lo stesso archivio: lo SHA-256 del contenuto in chiaro e la dimensione stanno negli eventi cifrati, quindi Telegram non li vede, e due copie dello stesso file nello stesso archivio continuano a condividere lo stesso documento. **Niente cifratura convergente**: il testo cifrato non dipende dal contenuto e non permette di riconoscere file uguali tra archivi o persone diverse.

## 7. Compatibilità

- Gli archivi v1 esistenti **restano come sono** e continuano ad aprirsi.
- La cifratura si sceglie **alla creazione di un archivio nuovo** (decisione D1). Un archivio cifrato è un archivio v2: GramVault 1.x precedenti non lo aprono. La 1.2.0 dice che l'archivio "non è verificabile"; dalla versione successiva il messaggio dice che è di una versione più recente e va aggiornato ([PROTOCOL_V2](PROTOCOL_V2.md#8-compatibilità)).
- Per portare un archivio esistente in un archivio cifrato basta l'export e un nuovo caricamento, come già oggi tra archivi. Una conversione automatica è possibile più avanti.

## 8. Fasi e stima

| Fase | Cosa | Stima |
| --- | --- | --- |
Nell'ordine deciso il 5 dicembre: prima i file in parti, poi la cifratura.

| Fase | Cosa | Stima |
| --- | --- | --- |
| P0. Spike delle parti | Un file di qualche GB diviso in parti, inviato con TDLib sul canale di prova e ricomposto; misure di velocità e di spazio temporaneo | 2 giorni |
| P1. Formato | Riferimento "file in parti" nel v1: specifica, parser, fixture byte per byte, reducer; versioni precedenti in sola lettura | 3-4 giorni |
| P2. Upload e download | Upload una parte alla volta con ripresa, senza copia intera nello staging; download, apertura, export, verifica dello SHA-256 completo, cartelle in Esplora file | 1-2 settimane |
| P3. Verifiche e guida | Parti mancanti, duplicate o in ordine sbagliato, interruzioni, file da molti GB; ricomposizione a mano nella guida | 3-4 giorni |
| C0. Spike della cifratura | Crate `age` in streaming su un file di qualche GB, decifrazione con lo strumento `age` esterno | 2 giorni |
| C1. Protocollo v2 | Bootstrap, documento chiave, eventi e checkpoint cifrati, didascalie; parser, fixture, compatibilità con il v1 | 1 settimana |
| C2. Archivi cifrati | Creazione con password e chiave di recupero, copia locale protetta, upload e download cifrati (anche a parti), PC nuovo, cambio password | 2 settimane |
| C3. Verifiche | Chiave sbagliata, documenti corrotti o troncati, PC nuovo; guida e avvisi sulla perdita della chiave | 1 settimana |

In tutto circa due mesi. I file in parti si possono rilasciare da soli dopo P3.

## 9. Decisioni da prendere

Tutte decise: D6 e la numerazione di D7 il 5 dicembre, le altre il 6 dicembre come proposte.

| # | Domanda | Decisione |
| --- | --- | --- |
| D1 | Cifratura solo per archivi nuovi, o anche conversione di quelli esistenti? | Solo archivi nuovi; conversione via export e nuovo caricamento |
| D2 | Come si sblocca l'archivio? | Password più chiave di recupero mostrata alla creazione |
| D3 | Quando si chiede la password? | Solo su un PC nuovo o dopo l'uscita da Telegram; altrimenti la chiave resta protetta sul PC come la sessione |
| D4 | Nome dei documenti su Telegram negli archivi cifrati | Opaco (`<id>.age`): il nome originale rivelerebbe il contenuto |
| D5 | Didascalie | Brevi e tecniche, con il tipo di documento: servono a riconoscere i documenti senza scaricarli |
| D6 | File oltre 2 GB anche negli archivi **non** cifrati, compresi quelli v1 esistenti? | Sì, con un'estensione del formato v1, e prima della cifratura: uscito con la 1.2.0 (#87) |
| D7 | Dimensione delle parti | 1900 MB, numerazione `.001`–`.999`. Il 13 dicembre è stato deciso di non renderla configurabile né più grande con Premium (#88 chiusa): senza Premium il limite resta 2000 MB, quindi l'impostazione servirebbe solo a fare parti più piccole, e la parte Premium non si può provare senza un account Premium |
| D8 | Nascondere le dimensioni con un riempimento? | No nella prima versione |
| D9 | Formato: age o STREAM di RustCrypto? | age, con chiavi post-quantum (spike C0) |

## 10. Spike C0 (6 dicembre 2026)

Programma a parte, fuori dal workspace (non nel repository), con il crate **age =0.13.0** su Windows 11. File: i 2.202.009.600 byte casuali della [prova reale di #87](validation/LIVE_VAULT.md#file-oltre-2-gb-a-parti-5-6-dicembre-2026-87). Strumento esterno: **rage 0.13.0** (`cargo install rage`).

| Prova | Esito |
| --- | --- |
| Cifratura in streaming, chiave post-quantum | 5,9 s (355 MiB/s), memoria massima 7 MiB |
| Cifratura in streaming, chiave X25519 | 4,4 s (474 MiB/s), 7 MiB |
| Spazio in più | +539.358 byte (0,024%): 16 byte ogni blocco da 64 KiB, più l'intestazione (circa 1,7 KB post-quantum, 0,3 KB X25519) |
| File cifrato tagliato in parti da 1900 MiB | 2 parti; ricomposte e decifrate in streaming in 5,1 s (412 MiB/s), 6 MiB, SHA-256 identico all'originale |
| Parti unite a mano (`copy /b`) e decifrate con rage | Stessi byte del file cifrato; rage lo decifra in 4 s con la chiave di recupero, SHA-256 identico |
| Chiave sbagliata | rage risponde "nessuna chiave corrispondente" e non scrive nulla |
| Documento chiave (identità cifrata con password, scrypt) | 259 byte; aperto con la password giusta in 0,38 s, rifiutato con quella sbagliata; circa 260 MiB di memoria per l'apertura, voluti da scrypt |

Conseguenze per C1 e C2:
- **Chiavi post-quantum.** In age 0.13 il tipo predefinito è l'ibrido ML-KEM-768 + X25519 (`mlkem768x25519`); X25519 sta dietro la feature `legacy`, la sua generazione è deprecata e rage avverte che quei file "potrebbero essere decifrati da un futuro computer quantistico". La chiave di recupero inizia con `AGE-SECRET-KEY-PQ-1`. La chiave pubblica è lunga (1959 caratteri), ma non serve sul canale: si ricava dall'identità.
- **Decifrare senza GramVault** richiede uno strumento che conosce le chiavi post-quantum, come rage 0.13; la guida dirà quale versione serve.
- **Soglia delle parti sulla dimensione cifrata.** Il file cifrato è un po' più grande dell'originale: il confine fra "un documento" e "parti" va calcolato dopo la cifratura.
- **Parti cifrate una per una.** Lo spike ha provato un flusso unico tagliato in parti; per lo staging e la ripresa dopo un riavvio si è scelto poi di cifrare ogni parte da sola ([sezione 4](#4-file-oltre-2-gb), [PROTOCOL_V2.md](PROTOCOL_V2.md#4-eventi)). Le fixture v2 lo provano: ogni parte si decifra da sola con rage 0.13.0 e i chiari uniti danno lo SHA-256 del file.
- **Crate in versione 0.x**, che si dichiara "beta, solo per test". Si fissa a una versione esatta, con `default-features = false` (post-quantum e scrypt, senza `legacy`); le fixture byte per byte del protocollo v2 e una decifrazione con rage nei test fermano un aggiornamento che cambiasse il formato. Licenza MIT OR Apache-2.0, MSRV 1.87 (il progetto usa 1.99.1). Con `legacy` lo spike porta 141 crate in tutto, molti già nel workspace: quelli nuovi si contano e si registrano in [DEPENDENCIES.md](DEPENDENCIES.md) quando il crate entra nel workspace.
- **Prestazioni e memoria** non sono un limite: cifratura e decifrazione vanno più veloci della linea verso Telegram e usano pochi MiB per qualunque dimensione.

## Fonti

- age, specifica del formato v1: https://age-encryption.org/v1 (C2SP).
- rage, implementazione Rust di age: https://github.com/str4d/rage.
- Rogaway, Hoang, Reyhanitabar, Vizár, "Online Authenticated-Encryption and its Nonce-Reuse Misuse-Resistance" (STREAM), CRYPTO 2015.
- [PROTOCOL_V1.md](PROTOCOL_V1.md), [COMPATIBILITY.md](COMPATIBILITY.md), #30 sezioni A e B.
