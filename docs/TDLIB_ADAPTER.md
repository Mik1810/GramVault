# Adattatore TDLib

Implementazione di [GV-03 / issue #4](https://github.com/Mik1810/GramVault/issues/4) nel package `gramvault-telegram`. Riferimento ABI: `td_json_client.h` della revisione fissata in `native/tdlib.lock.json`; [contratto JSON ufficiale](https://core.telegram.org/tdlib/docs/td__json__client_8h.html).

## Proprietà e sequenza

`Client::open` avvia un solo thread ricevitore. La DLL Windows è aperta su quel thread da percorso assoluto, con ricerca dipendenze limitata alla directory DLL e ai default sicuri del sistema. Tutto l'unsafe dell'adattatore è confinato in `ffi.rs`. Il modulo è mantenuto caricato per tutta la vita del client; i puntatori restituiti da TDLib vengono copiati immediatamente in byte Rust. Un guard process-wide impedisce due sessioni native con due receive loop concorrenti. Per il v1 a singolo vault/account è una limitazione intenzionale: un futuro multi-account richiede un dispatcher globale condiviso.

Le richieste entrano in una coda limitata e ricevono ID monotoni u64 serializzati come stringhe in `@extra`. La mappa dei waiter è installata prima di `td_send`. Ogni risposta deve avere il `@client_id` della sessione: una risposta di un altro client non può risolvere un waiter locale. Non viene usato alcun intermedio f64 per gli ID; gli int64 TDLib codificati come stringhe restano stringhe JSON. `Response::decode` richiede il DTO dell'operazione; errori di deserializzazione non includono il payload.

Un timeout o l'abbandono della future rimuove il waiter, senza inviare una cancellazione remota. Le risposte successive diventano `LateResponse`, da riconciliare con le operazioni persistenti. Le descrizioni degli errori TDLib sono richieste dal parser ma scartate; restano codice e classe retry/auth/permission/parameters/other. Request, Response e Observation hanno Debug oscurato.

## Ordine, persistenza e pressione

`ObservationSink::commit` viene chiamato sincronicamente prima di inoltrare un'osservazione al consumer. L'apertura richiede un sink esplicito: non esiste un default di produzione che accetta aggiornamenti senza registrarli. L'implementazione catalogo/SQLite arriverà nella sua issue; i test usano un sink registratore, lo smoke senza login usa solo un contatore. Non si dichiara già disponibile la persistenza catalogo.

Gli aggiornamenti noti e futuri restano nello stesso ordine di ricezione. Tipi ignoti validi sono inoltrati con il payload opaco; JSON malformato produce una segnalazione senza testo originale. La coda notifiche è limitata e il dispatcher trattiene al massimo un aggiornamento già registrato: quando è piena, non riceve altri oggetti e non invia nuove richieste. Deadline e richiesta di arresto continuano a essere controllate. Un errore del sink ferma il dispatcher senza notificare il consumer; il processo deve considerare la sessione guasta e riconciliare al riavvio.

`ConfirmationJournal` conserva conferme precoci con chat/message ID e operation_id/marker forniti dal protocollo. Il registro ha capacità e TTL espliciti: nessuna eviction silenziosa; overflow restituisce un errore, scadenza restituisce le chiavi da riconciliare. La correlazione concreta dei marker degli upload verrà collegata al protocollo e all'outbox nelle rispettive issue. Il journal non sostituisce le osservazioni persistenti del sink.

## Chiusura

`shutdown` chiude l'ingresso, rifiuta i comandi non inviati, invia `close` e continua a ricevere fino a `authorizationStateClosed`, con deadline. `logOut` non è usato e viene rifiutato dalla API generica delle richieste. Il consumer deve continuare a drenare la coda durante shutdown: avviare un task consumer indipendente prima delle richieste, poi attendere shutdown e la fine del task.

Solo l'osservazione di Closed permette lo scaricamento DLL. Su errore o deadline senza Closed la DLL rimane residente e il guard globale resta occupato fino all'uscita del processo; tentare una nuova sessione nello stesso processo restituisce errore. Questa scelta evita accessi a memoria scaricata da thread TDLib ancora vivi. Drop richiede la chiusura sul thread dedicato, senza bloccare il chiamante; per verificarne l'esito usare sempre shutdown esplicito. Un sink che blocca indefinitamente blocca anche il thread: le implementazioni devono limitare il tempo delle transazioni, senza chiamare l'adattatore dal sink.

## Verifica

In WSL: `bash scripts/dev-wsl.sh test --workspace`, `clippy --workspace --all-targets -- -D warnings` e `check --workspace --all-targets --target x86_64-pc-windows-msvc`.

Su runner Windows, `scripts/Test-TdLib.ps1` esegue sia lo smoke ABI originale sia `gramvault-tdlib-smoke --adapter ABSOLUTE_DLL_PATH`. La seconda modalità carica l'adattatore reale, legge la versione con risposta tipizzata, drena gli aggiornamenti e richiede Closed. Nessuna credenziale o login necessario. Il successo dei test con transport simulato non dimostra il successo di questo test DLL reale.

## Accesso con codice QR

`requestQrCodeAuthentication` si invia solo al posto del numero. Da `authorizationStateWaitOtherDeviceConfirmation` TDLib 1.8.72 rifiuta `setAuthenticationPhoneNumber`: per tornare al numero serve `logOut`, che senza un accesso cancella solo i dati di TDLib, e poi un client nuovo. Ogni rinnovo del codice è un nuovo stato, con una generazione sua: un comando nato per il codice di prima viene rifiutato. Chi conferma il link dà accesso al proprio account, quindi il link va solo alla finestra.

## Nome dei documenti dati

Telegram mostra il nome del file locale inviato. Prima di inviare un documento dati, l'adattatore espone gli stessi byte dello staging con il nome originale del file, in `staging/<operazione>.named/<nome>`: hard link quando il file system lo consente, copia altrimenti. I nomi non validi su Windows passano da `windows_safe`, la stessa conversione dell'export. La cartella viene rimossa insieme alla copia `.ready` quando l'operazione è confermata, non prima, perché TDLib può leggere il file durante l'upload. Didascalia, dimensione e verifica del documento non cambiano, quindi il formato del vault resta lo stesso e i documenti già pubblicati con nome `<operazione>.ready` restano validi. Così il canale resta leggibile anche senza GramVault. Con la futura cifratura il nome andrà deciso di nuovo, perché rivela il contenuto.

## Rete e permesso di scrittura

TDLib non osserva la rete del sistema: senza avvisi si accorge di una caduta solo quando un ping o una richiesta va a vuoto, anche dopo decine di secondi. Il driver legge ogni secondo il livello di connettività che Windows calcola per l'icona di rete (`GetNetworkConnectivityHint`, cercata a runtime in `iphlpapi.dll`; senza di essa la funzione è assente e nulla cambia). Le schede virtuali senza uscita verso Internet, come Hyper-V o una VPN senza rete sotto, non contano. Quando l'accesso a Internet sparisce il driver invia `setNetworkType` con `networkTypeNone` e TDLib passa subito ad attendere la rete; quando torna invia `networkTypeOther` e TDLib si riconnette senza aspettare i suoi tempi. Si inoltrano solo i cambi visti durante l'esecuzione: su una rete dove Windows non segnala mai l'accesso a Internet, per esempio perché la sua sonda è bloccata, TDLib non viene mai fermato.

Un cambio di connessione revoca il permesso di scrittura. Appena TDLib torna pronto, il driver lo riprende da solo, al più ogni 5 secondi. All'apertura il vault legge tutta la history per trovare e verificare il bootstrap e ne ricorda il messaggio. Le riautorizzazioni successive rileggono solo quel messaggio e controllano che sia ancora un bootstrap valido dello stesso vault, con la stessa identità del catalogo locale. Si torna alla scansione completa se la revoca è stata causata da un messaggio del canale (bootstrap modificato, cancellazione definitiva, nuovo documento con aspetto da bootstrap), finché una scansione completa non riesce, oppure se la verifica mirata fallisce per qualunque motivo. La lettura completa serve quindi solo all'apertura e in questi casi. Non ha un limite di pagine: fino alla 1.11.1 si fermava a 200 pagine da 100 messaggi o dopo 2 minuti, e un archivio più lungo non si apriva.
## Proxy

Il proxy salvato da GramVault è quello che conta: TDLib ha un elenco suo nel database, che un'uscita cancella. A ogni avvio `addProxy` o `disableProxy` parte prima di `setTdlibParameters`; TDLib lo esegue subito dopo i parametri, quindi la prima connessione passa già dal proxy. Poi i proxy non in uso si tolgono dall'elenco di TDLib, password comprese.

Le richieste vanno dirette al thread di TDLib e non passano dal ciclo della sessione: con un proxy che non risponde quel ciclo può essere fermo ad aspettare la connessione. `testProxy` funziona anche prima dei parametri e non cambia la connessione in uso. Per SOCKS5 TDLib distingue le credenziali rifiutate (`Wrong username or password`, `Unsupported authentication mode`); per HTTP e MTProto no, e risulta un proxy che non risponde.

Se il file cifrato non si legge, la sessione non parte, perché potrebbe collegarsi direttamente: si sceglie un altro proxy o si toglie. Se TDLib rifiuta una modifica, torna salvato il proxy di prima.

Lo applica solo l'app: la CLI usa il proxy che TDLib ricorda nel profilo, se c'è.
