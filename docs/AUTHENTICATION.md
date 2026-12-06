# Autenticazione e selezione del canale

Implementazione in corso di [GV-04 / #5](https://github.com/Mik1810/GramVault/issues/5). Target applicativo Windows; sviluppo e test del core in WSL. Il 6 novembre 2026 un test personale autorizzato nella Sandbox ha verificato login con 2FA, identificazione dell'account, elenco completo dei canali, riapertura autenticata senza nuovi input, selezione del canale privato con permessi di pubblicazione e discovery della cronologia. Logout confermato, chiave protetta rimossa, Sandbox fermata e copia temporanea del `.env` eliminata. Non sono stati inviati messaggi o file nel canale.

## Componenti

- `telegram/auth.rs`: macchina guidata da updateAuthorizationState della revisione TDLib fissata. Parametri, telefono, codice, password, email, conferma da altro dispositivo, acquisto Premium, registrazione, ready/logout/closing/closed e stato futuro sono distinti.
- `telegram/chats.rs`: elenco candidati da loadChats e aggiornamenti ordinati. Include lista principale e archivio; una risposta corta non conclude il caricamento, che termina con il 404 documentato. Ordinamento con int64 decimali esatti, indice BTreeSet e lookup HashMap; massimo 10.000 record, pagine fino a 1.000, errore esplicito oltre il limite.
- `app/session.rs`: separa rete, identità autenticata e autorizzazione del canale. I token di destinazione scadono su disconnessione, cambio della destinazione, revoca permessi o auth non valida. Un aggiornamento di un supergruppo estraneo non ferma il vault corrente.
- `app/profile.rs`: profilo pre-auth con UUID stabile in `sessions/<profile_id>`, lock OS, account associato dopo getMe, salvataggio atomico di account/canale/vault. Ripristinare una selezione dal disco non ripristina l'autorità di scrittura.
- `platform/secrets.rs`: chiave DB casuale di 32 byte, protetta per l'utente Windows con DPAPI e scritta atomicamente su disco solo cifrata. Chiave esistente corrotta, non decifrabile o mancante con DB già presente: errore, mai sostituzione automatica. Nessun fallback di produzione in chiaro su Linux. La stessa protezione (`ProtectedFile`) conserva la chiave di ogni archivio cifrato (#90, `app/archive_key.rs`); il logout confermato cancella quelle dell'account prima della chiave del DB, così su quel PC la password dell'archivio si chiede di nuovo. Una copia danneggiata o di un altro archivio non si usa: l'app chiede di nuovo la password e la sostituisce.
- `app/live_session.rs`: controller reale con TDLib, profilo e directory canali. Consuma aggiornamenti durante le richieste, l'attesa dell'input e lo shutdown; inizializza automaticamente solo i parametri e getMe. Gli input utente richiedono la challenge corrente, con generazione verificata.

## Credenziali e input

L'app API personale rimane nel file `.env` locale scelto dall'utente, escluso da Git. Il loader non modifica l'ambiente globale e restituisce errori statici; Debug di credenziali, input, parametri e payload è oscurato. L'hash posseduto dal loader e il buffer sorgente vengono azzerati al rilascio. Questo non promette l'assenza di ogni copia temporanea nella serializzazione JSON o nella memoria TDLib.

La chiave casuale del DB TDLib è distinta da api_hash e da eventuali future chiavi dei file. È conservata con DPAPI nel profilo. Il frontend deve usare `wait_for_input` mentre attende una risposta locale, poi inviare l'input con la challenge originale: se TDLib ha cambiato stato, l'input è rifiutato come obsoleto. Un errore di codice consente un nuovo tentativo nello stesso stato; una risposta ok non simula ready, che viene solo da TDLib. Non si assume consegna SMS: Telegram, SMS, chiamate e altri metodi sono distinguibili.

Acquisti, registrazione e metodi futuri non producono comandi automatici. Una conferma dispositivo espone il link solo tramite accesso esplicito del frontend, senza inserirlo nei log. Il frontend dovrà presentare una spiegazione e richiedere una decisione dell'utente quando incontra un metodo non implementato.

## Destinazione

`LiveSession::select_channel` legge il chat richiesto, il supergruppo e l'appartenenza dell'account corrente. Prima di salvare la selezione verifica ID coerenti, tipo canale, assenza di username pubblici e diritti di pubblicazione di creator/admin. Un'altra identità autenticata è rifiutata dal profilo già associato.

Il [serializzatore JSON della revisione TDLib fissata](https://github.com/tdlib/td/blob/4c6377aa7386c39217878a9a56d581922ad37ca4/td/generate/tl_json_converter.cpp) omette i campi di tipo oggetto quando il puntatore è nullo. Per un canale privato `usernames` può quindi mancare: il parser accetta l'omissione e il null esplicito come `None`, senza accettare oggetti usernames malformati o ignorare campi obbligatori come status e membership. Un test di regressione copre questa forma reale, che il primo controllo rifiutava.

La selezione non invia messaggi e non inizializza un vault. `inspect_bootstrap` legge pagine di history solo del canale selezionato: verifica chat ID, ordine dei messaggi e cursore, segnala i candidati GV1 BOOTSTRAP anche se il marker è invalido o indica un altro vault. `no_earlier_messages_returned` descrive la pagina ricevuta, non è una prova di validità/assenza di un archivio. Non scarica né valida ancora i byte del documento di controllo.

In assenza di bootstrap validato dal protocollo, la destinazione resta non autorizzata alla scrittura. `BootstrapEvidence` definisce il punto di integrazione con il parser: un marker in caption o una ricerca senza risultati non bastano a produrre ExistingValidated. Il parser concreto e la riconciliazione della history delle relative issue devono essere collegati prima di inizializzare un archivio.

## Close e logout

Close conserva il profilo e la sessione Telegram. Logout è un metodo esplicito del client, ferma nuove richieste, invia logOut e attende Closed. Solo dopo esito di chiusura positivo e Closed osservato il controller elimina il segreto protetto e resetta l'associazione locale; file esportati e directory del vault non sono cancellati. Logout non richiesto o perdita auth rendono la sessione invalidata e fermano i job; una disconnessione temporanea richiede rivalidazione della destinazione, senza essere confusa con revoca dell'account.

Il controller di autenticazione non esegue ancora job del vault. Espone gli effetti StopJobs/IdentifyAccount/RemoveSessionSecrets al futuro orchestratore; l'integrazione degli scheduler avverrà nella relativa milestone.

## Verifica

La prova nativa locale ha riprodotto un timeout pur avendo TDLib già prodotto lo stato successivo durante `setTdlibParameters`. Il controller ora ricontrolla la challenge subito dopo la risposta, anziché aspettare obbligatoriamente un altro update. La probe emette soltanto nomi noti degli stati di autenticazione, numero di apertura e sequenza: nessun payload o valore inserito.

La correzione è stata verificata nella Sandbox senza rete con cinque processi consecutivi, due aperture dello stesso profilo sintetico per processo: dieci richieste telefono e dieci Closed osservati, chiave protetta riutilizzata a ogni riapertura. Provata anche la CLI headless: pubblicazione `Phone`, rifiuto di limite pagina invalido e input obsoleto senza esporne il valore, consumo dell'input valido e `close` con stato finale `Closed` ed exit 0. Questi risultati usano strumenti compilati in WSL e DLL del bundle CI verificato; non sono un login personale né la prova dei canali remoti.

Le firme auth usate nei test sono estratte dal td_api.tl con SHA-256 d8c530565eb7b908ee7f40580ccc468670ac87b0f6f4a8c141f84e25dcb6a2e9, revisione 4c6377aa7386c39217878a9a56d581922ad37ca4. Fixture: `tests/fixtures/tdlib/auth-signatures.tl`. I test confrontano campi e tipi delle richieste effettivamente serializzate, non una vecchia API TDLib con parametri annidati.

`Test-TdLib.ps1` aggiunge `--auth-probe`: credenziali di fixture, due aperture dello stesso profilo temporaneo, parametri reali, attesa telefono, close reale e verifica che il blob DPAPI non cambi al riavvio. Non invia un telefono e non dimostra un login personale, né il funzionamento dei canali remoti. Il sink di questa prova è volutamente limitato al profilo senza account; non è un sostituto del catalogo per un vault in produzione.

## Frontend CLI locale

`gramvault-cli auth --dll ABSOLUTE_DLL_PATH --env-file ABSOLUTE_ENV_PATH --profile-id UUID` usa input terminale senza eco per telefono, codice, password ed email. La directory dati è quella applicativa, oppure l'override globale `--data-dir ABSOLUTE_PATH`. `--logout` richiede logout esplicito dopo l'identificazione dell'account. Nessun dato di login è passato negli argomenti di processo; per acquisti, registrazione o metodi non supportati la CLI termina con una spiegazione, senza procedere automaticamente.

Per la Sandbox senza desktop, `--input-dir ABSOLUTE_DIRECTORY` attiva un canale locale a file. È una modalità diagnostica opt-in: non va puntata a una cartella pubblica, condivisa con altri utenti o sincronizzata online. Non vengono avviati login reali da CI.

- Il controller pubblica `status.json` atomicamente con identificatore `protocol=gramvault-local-auth-v1`, stato, generazione, tipo di consegna, eventuale errore oscurato e risultato dell'ultimo comando. Non contiene api_hash, telefono, password o codice. Gli esiti rimangono visibili fino al comando o stato successivo; il file non viene riscritto quando invariato.
- Il produttore locale scrive una richiesta in un file temporaneo e lo rinomina atomicamente in `request.json`. Una richiesta valida viene consumata e rimossa. I valori non vengono copiati in status o diagnostica; il buffer originale viene azzerato. Un file incompleto/non valido resta disponibile per la correzione e non genera chiamate Telegram.
- Comandi di autenticazione: `phone`, `code`, `password`, `email_address`, `email_code`; campi obbligatori `generation` e `value`. La generazione deve coincidere con quella di status. Nessuna telefonata, codice o password deve essere inserita in chat/GitHub.
- Comandi di gestione: `list_channels` con `offset` e `limit`, `select_channel` con `chat_id` e `vault_id`, `inspect_bootstrap` con `before_message_id` inizialmente 0 e poi il cursore restituito, `close`, `logout`. Nessuna richiesta TDLib arbitraria può essere inviata da questo canale.
- Comandi del vault, per le prove sul canale reale. Dopo `select_channel`:
  - `open_vault` riapre il catalogo locale. Prima rilegge e verifica il bootstrap: account, canale, vault, radice, writer e policy devono coincidere, mentre la head può essere avanti.
  - `adopt_vault` con `confirm_chat_id` e `genesis_hash` prende in carico il vault su un'installazione senza catalogo e lo ricostruisce dal canale. Usa un checkpoint valido se c'è, altrimenti riapplica gli eventi dal bootstrap. Va usato solo se l'altro writer è fermo: il protocollo v1 non ha un lock distribuito.

  Con il vault aperto:
  - `vault_status` riporta head, conteggi e checkpoint.
  - `import_folder` con `source` assoluto importa una cartella e svuota la coda di upload.
  - `export_vault` con `destination` assoluta esporta tutto il vault e verifica gli hash del manifest.
  - `create_checkpoint` crea un checkpoint del vault.
  - `verify_restore` ripristina l'ultimo checkpoint in un catalogo temporaneo e confronta head e albero con quello locale.
  - `reconcile` con `copy_checks` opzionale (predefinito 20) esegue una riconciliazione.

  Nessun comando cancella messaggi dal canale. Selezionare di nuovo il canale o ricontrollare il bootstrap revoca l'autorità di scrittura: dopo serve un nuovo `open_vault`.
- L'elenco esplicito restituisce ID e titoli dei canali candidati in quella cartella privata. Selezionare un canale salva la selezione ma restituisce `write_authorized=false` e `bootstrap=unverified`; non inizializza un vault.

Il sink della diagnostica CLI registra solo sequenza/tipo dell'osservazione in un file temporaneo, con rotazione a 1 MiB e cancellazione alla chiusura. Questo registro oscurato non sostituisce il catalogo delle osservazioni dei trasferimenti, che non sono avviati da questo comando.

### Pagina diagnostica locale

`tools/local-auth/index.html` accompagna questa modalità senza desktop nella Sandbox. Aprire la pagina in Chrome o Edge sul PC host, premere «Collega la cartella di input» e scegliere manualmente la sola cartella privata già predisposta dalla CLI. La pagina verifica l'identificatore del protocollo e lo stato prima di accettare la cartella; il browser richiede all'utente il permesso di accesso. Non scegliere la cartella del repository. La pagina non carica risorse esterne e la CSP vieta connessioni di rete.

Telefono, codice, password ed email vanno digitati esclusivamente nel campo locale nascosto. Prima di pubblicare il comando la pagina rilegge stato e generazione, rifiuta una challenge cambiata e svuota il campo dopo la consegna. Il file viene pubblicato alla chiusura di `FileSystemWritableFileStream`; un eventuale file inizialmente vuoto non viene eseguito dalla CLI. La CLI attende 300 ms anche dopo un input invalido per evitare cicli occupati. Limiti di paginazione, ID del canale e cursori invalidi sono rifiutati prima di qualsiasi richiesta remota.

I pulsanti consentono di elencare i canali, chiudere conservando la sessione oppure richiedere esplicitamente logout. I titoli dei canali sono resi come testo. Questa pagina è un ausilio diagnostico e non sostituisce l'explorer della milestone M6. La verifica sintattica JavaScript e i controlli statici non dimostrano ancora il funzionamento del selettore di cartella nel browser né un accesso Telegram personale: queste prove restano da eseguire.

La CI Windows compila anche la CLI, ne verifica l'avvio con PATH minimo e la include nel bundle insieme a `tools.windows-x64.json`: hash, size, commit sorgente/head e run ID. Sul PC di sviluppo Smart App Control può bloccare anche i build script Cargo appena generati; non si modificano le protezioni per aggirarlo. Si usano gli artefatti CI verificati nella Sandbox autorizzata.

### Compilazione Windows da WSL per lo sviluppo

`scripts/build-windows-from-wsl.sh` può produrre i due tool Rust usando il compilatore Linux e `rust-lld` della toolchain fissata, con le librerie MSVC e SDK già installate sul PC. Non scarica Microsoft SDK, non accetta nuove licenze, non modifica policy Windows e non avvia gli eseguibili prodotti. Impostare `GRAMVAULT_MSVC_LIB` al percorso WSL assoluto di `VC/Tools/MSVC/<version>/lib/x64` e `GRAMVAULT_WINDOWS_SDK_LIB` a quello di `Windows Kits/10/Lib/<version>`, quindi eseguire da WSL:

```bash
bash scripts/build-windows-from-wsl.sh
```

La directory predefinita è `.local/target-windows-from-wsl/x86_64-pc-windows-msvc/release`; `CARGO_TARGET_DIR` può scegliere un'altra directory di build. I percorsi con spazi sono passati come argomenti distinti tramite `CARGO_ENCODED_RUSTFLAGS`. Sono ammessi solo `build`, `check` e `clippy`; i risultati si eseguono nella Sandbox di prova. La verifica locale ha usato Rust 1.99.1, librerie MSVC 14.44.35207 e Windows SDK 10.0.26100.0. Questo percorso è limitato agli attuali tool Rust: non compila TDLib e non configura automaticamente future dipendenze C/C++.

La documentazione Rust considera la [cross-compilazione MSVC da host non Windows non supportata](https://github.com/rust-lang/rust/blob/main/src/doc/rustc/src/platform-support/windows-msvc.md). Il successo locale è una prova per questa combinazione, non una nuova baseline di rilascio: la build nativa Windows CI e i relativi test rimangono necessari.

### Verifica dell'artefatto scaricato

Prima dell'estrazione, eseguire con Python 3 il comando seguente, sostituendo i tre valori attesi con quelli letti dai metadati GitHub del run e dell'artefatto selezionati. Il digest deve provenire da GitHub, non essere calcolato dallo stesso ZIP e poi usato come riferimento di fiducia. Per il campo GitHub `sha256:...`, passare soltanto le 64 cifre esadecimali.

```text
python -B scripts/verify_ci_bundle.py ABSOLUTE_ZIP_PATH --expected-digest SHA256 --expected-head COMMIT_HEAD_SHA --expected-run RUN_ID
```

Il controllo non estrae né esegue file. Verifica digest dell'archivio, identità del run/head, revisione sorgenti e configurazione native contro `native/tdlib.lock.json`, hash e dimensione di tutte le DLL e dei due tool, presenza delle quattro notice. Rifiuta file aggiuntivi (inclusi `.env`), collisioni di nomi Windows, symlink, percorsi ambigui e ZIP oltre i limiti di dimensione. `source_revision` identifica il commit effettivamente compilato, che nella CI di una PR può essere il merge di prova; `head_revision` identifica il branch della PR. Il risultato `ok` descrive l'integrità del pacchetto rispetto ai metadati del run, non la firma del publisher né il superamento delle prove applicative. Dopo la verifica estrarre solo in una nuova directory locale e usare il pacchetto nella Sandbox di prova.

Cinque test con ZIP sintetici verificano percorso valido e rifiuto di digest/run/commit errati, binari mancanti o alterati, file privati inattesi, collisioni/percorso di uscita e revisioni native differenti. Non contengono eseguibili reali o dati di account. Comando: `python -B -m unittest discover -s scripts -p test_verify_ci_bundle.py -v`; la CI esegue questi test su Windows e Linux.
