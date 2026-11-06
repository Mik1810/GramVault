# Autenticazione e selezione del canale

Implementazione in corso di [GV-04 / #5](https://github.com/Mik1810/GramVault/issues/5). Target applicativo Windows; sviluppo e test del core in WSL. Non sono stati eseguiti login con un account personale per validare questo codice.

## Componenti

- `telegram/auth.rs`: macchina guidata da updateAuthorizationState della revisione TDLib fissata. Parametri, telefono, codice, password, email, conferma da altro dispositivo, acquisto Premium, registrazione, ready/logout/closing/closed e stato futuro sono distinti.
- `telegram/chats.rs`: elenco candidati da loadChats e aggiornamenti ordinati. Include lista principale e archivio; una risposta corta non conclude il caricamento, che termina con il 404 documentato. Ordinamento con int64 decimali esatti, indice BTreeSet e lookup HashMap; massimo 10.000 record, pagine fino a 1.000, errore esplicito oltre il limite.
- `app/session.rs`: separa rete, identità autenticata e autorizzazione del canale. I token di destinazione scadono su disconnessione, cambio della destinazione, revoca permessi o auth non valida. Un aggiornamento di un supergruppo estraneo non ferma il vault corrente.
- `app/profile.rs`: profilo pre-auth con UUID stabile in `sessions/<profile_id>`, lock OS, account associato dopo getMe, salvataggio atomico di account/canale/vault. Ripristinare una selezione dal disco non ripristina l'autorità di scrittura.
- `platform/secrets.rs`: chiave DB casuale di 32 byte, protetta per l'utente Windows con DPAPI e scritta atomicamente su disco solo cifrata. Chiave esistente corrotta, non decifrabile o mancante con DB già presente: errore, mai sostituzione automatica. Nessun fallback di produzione in chiaro su Linux.
- `app/live_session.rs`: controller reale con TDLib, profilo e directory canali. Consuma aggiornamenti durante le richieste, l'attesa dell'input e lo shutdown; inizializza automaticamente solo i parametri e getMe. Gli input utente richiedono la challenge corrente, con generazione verificata.

## Credenziali e input

L'app API personale rimane nel file `.env` locale scelto dall'utente, escluso da Git. Il loader non modifica l'ambiente globale e restituisce errori statici; Debug di credenziali, input, parametri e payload è oscurato. L'hash posseduto dal loader e il buffer sorgente vengono azzerati al rilascio. Questo non promette l'assenza di ogni copia temporanea nella serializzazione JSON o nella memoria TDLib.

La chiave casuale del DB TDLib è distinta da api_hash e da eventuali future chiavi dei file. È conservata con DPAPI nel profilo. Il frontend deve usare `wait_for_input` mentre attende una risposta locale, poi inviare l'input con la challenge originale: se TDLib ha cambiato stato, l'input è rifiutato come obsoleto. Un errore di codice consente un nuovo tentativo nello stesso stato; una risposta ok non simula ready, che viene solo da TDLib. Non si assume consegna SMS: Telegram, SMS, chiamate e altri metodi sono distinguibili.

Acquisti, registrazione e metodi futuri non producono comandi automatici. Una conferma dispositivo espone il link solo tramite accesso esplicito del frontend, senza inserirlo nei log. Il frontend dovrà presentare una spiegazione e richiedere una decisione dell'utente quando incontra un metodo non implementato.

## Destinazione

`LiveSession::select_channel` legge il chat richiesto, il supergruppo e l'appartenenza dell'account corrente. Prima di salvare la selezione verifica ID coerenti, tipo canale, assenza di username pubblici e diritti di pubblicazione di creator/admin. Un'altra identità autenticata è rifiutata dal profilo già associato.

La selezione non invia messaggi e non inizializza un vault. In assenza di bootstrap validato dal protocollo, la destinazione resta non autorizzata alla scrittura. `BootstrapEvidence` definisce il punto di integrazione con parser/history: un marker in caption o una ricerca senza risultati non bastano a produrre ExistingValidated. Il parser concreto e la discovery completa delle relative issue devono essere collegati prima di dichiarare completata questa parte di #5 o inizializzare un archivio.

## Close e logout

Close conserva il profilo e la sessione Telegram. Logout è un metodo esplicito del client, ferma nuove richieste, invia logOut e attende Closed. Solo dopo esito di chiusura positivo e Closed osservato il controller elimina il segreto protetto e resetta l'associazione locale; file esportati e directory del vault non sono cancellati. Logout non richiesto o perdita auth rendono la sessione invalidata e fermano i job; una disconnessione temporanea richiede rivalidazione della destinazione, senza essere confusa con revoca dell'account.

Il controller di autenticazione non esegue ancora job del vault. Espone gli effetti StopJobs/IdentifyAccount/RemoveSessionSecrets al futuro orchestratore; l'integrazione degli scheduler avverrà nella relativa milestone.

## Verifica

Le firme auth usate nei test sono estratte dal td_api.tl con SHA-256 d8c530565eb7b908ee7f40580ccc468670ac87b0f6f4a8c141f84e25dcb6a2e9, revisione 4c6377aa7386c39217878a9a56d581922ad37ca4. Fixture: `tests/fixtures/tdlib/auth-signatures.tl`. I test confrontano campi e tipi delle richieste effettivamente serializzate, non una vecchia API TDLib con parametri annidati.

`Test-TdLib.ps1` aggiunge `--auth-probe`: credenziali di fixture, due aperture dello stesso profilo temporaneo, parametri reali, attesa telefono, close reale e verifica che il blob DPAPI non cambi al riavvio. Non invia un telefono e non dimostra un login personale, né il funzionamento dei canali remoti. Il sink di questa prova è volutamente limitato al profilo senza account; non è un sostituto del catalogo per un vault in produzione.
