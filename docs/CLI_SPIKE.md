# Spike CLI reale — GV-05 / issue #6

Strumenti diagnostici opt-in per verificare TDLib prima del protocollo del vault. Non inizializzano archivi e non implementano l'upload dei file dell'utente.

## Stato e precondizioni

Implementati comandi, ricevute e registro delle conferme. La sequenza personale autorizzata con due probe è stata completata il 6 novembre 2026; risultati in [GV-05](validation/GV-05.md). Nuove esecuzioni richiedono di scegliere esplicitamente target ed effetti da eseguire.

Tutti i comandi richiedono percorsi assoluti per DLL, file credenziali, directory dati e directory probe privata. Usare lo stesso profile-id del login. Il profilo deve essere già autenticato e non aperto da un altro processo. I comandi standalone lo chiudono conservando la sessione. Telefono, codici e password non sono argomenti di processo.

Su un profilo nuovo caricare prima i canali tramite list_channels del broker auth, fino a trovare il target. getChat richiede che la chat sia nota a TDLib: un errore 400 prima di questo caricamento non dimostra che il canale sia assente.

## Comandi

Ogni comando della tabella riceve questi argomenti comuni:

    gramvault-cli --data-dir ABS_DATA_DIR COMMAND --dll ABS_DLL --env-file ABS_ENV --profile-id PROFILE_UUID --probe-dir ABS_PROBE_DIR ...

Sostituire i segnaposto prima dell'esecuzione.

| COMMAND | Argomenti specifici | Effetto |
| --- | --- | --- |
| inspect-channel | --chat-id NEGATIVE_CHAT_ID | Verifica tipo privato, appartenenza e diritti senza inviare |
| upload-probe | --chat-id NEGATIVE_CHAT_ID --confirm-chat-id NEGATIVE_CHAT_ID --operation-id UUID --bytes 65536 | Genera un documento sintetico, lo invia e verifica il download |
| download-probe | --operation-id UUID | Risolve nuovamente il messaggio e verifica i byte dopo un riavvio |
| history-probe | --chat-id NEGATIVE_CHAT_ID --before-message-id 0 | Legge una pagina limitata e restituisce il cursore |
| clear-cache-probe | --operation-id UUID | Elimina solo la cache verificata della probe; preserva il messaggio remoto |
| delete-probe | --operation-id UUID --confirm-chat-id NEGATIVE_CHAT_ID | Elimina solo il messaggio sintetico registrato e verificato |

Il target confermato deve coincidere con chat-id. La cancellazione non accetta ID di messaggi arbitrari. Per upload-probe l'UUID può essere omesso e generato dal client; conservarlo dalla ricevuta, soprattutto in caso di esito incerto.

Per una Sandbox senza desktop, aggiungere --probe-dir ABS_PROBE_DIR al comando auth con --input-dir. Senza questa opzione il broker auth rifiuta le probe. Con l'opzione attiva, pubblicare atomicamente request.json:

    {
      "command": "probe",
      "action": {
        "operation": "upload",
        "chat_id": -100123,
        "confirm_chat_id": -100123,
        "operation_id": "11111111-1111-4111-8111-111111111111",
        "bytes": 65536,
        "disconnect_ms": 0
      }
    }

Il canale dell'esempio è fittizio. Le altre operazioni sono inspect_channel, history, download, clear_cache e delete, con i campi delle rispettive opzioni CLI. Il risultato compare sotto result.probe in status.json. Nessuna richiesta TDLib arbitraria viene accettata.

## Ricevute, ordine e conferme

Ogni upload genera soltanto dati casuali sintetici, da 1 byte a 8 MiB. Nella directory dell'operazione crea reference.bin e una copia upload.bin. Prima dell'invio registra UUID, account, canale, dimensione e SHA-256. Caption: GVPROBE op=<uuid> sha256=<hash>. Questo marker è distinto dal protocollo del vault.

L'intento viene salvato prima di sendMessage. L'eventuale ID temporaneo rimane distinto dal definitivo di updateMessageSendSucceeded. Una conferma precoce non viene sovrascritta dalla risposta pending. Il completamento del file è solo progresso: non dimostra l'invio del documento. Conflitti e mancati commit impediscono la pubblicazione della conferma.

Le ricevute UUID.json sono atomiche e sincronizzate. active.json impedisce nuove probe quando l'esito precedente è incerto; uno stesso UUID non reinvia. Un esito incerto va riconciliato tramite il marker. Questi file diagnostici non promettono il recupero di produzione sotto ogni perdita di alimentazione: catalogo/outbox restano nelle relative issue.

Le trace per run registrano sequenza e tipo. ID e progressi vengono aggiunti solo per la probe corrente; payload auth, caption arbitrarie e descrizioni server non vengono serializzati. Gli eventi rilevanti sono sincronizzati prima della notifica. Ogni trace è limitata a 16 MiB; superare il limite ferma il dispatcher e richiede riconciliazione.

## Verifica remota e cache

La ricerca usa un marker non vuoto. Nella revisione TDLib fissata questo percorre il ramo server; il ramo database richiede una query vuota. Il messaggio viene verificato per chat, ID e contenuto. Una ricerca senza risultato non autorizza reinvii.

Dopo la conferma, il tool verifica ed elimina soltanto la propria upload.bin; reference.bin resta disponibile. Risolve nuovamente il file dal messaggio, richiede una posizione nella directory file TDLib del profilo e confronta SHA-256 e dimensione con la sorgente registrata. Vecchi file ID e percorsi di cache non sono identità persistenti.

clear-cache-probe verifica che il file sia una copia gestita da TDLib, chiama deleteFile e controlla che il messaggio remoto rimanga. delete-probe riscarica e verifica i byte prima di deleteMessages, poi attende l'update permanente e ricontrolla la ricerca. I messaggi preesistenti dell'utente non vengono selezionati.

## Interruzione e capacità

L'opzione --disconnect-ms può interrompere brevemente l'indicazione di rete della sola istanza TDLib, fino a 10 secondi. Viene tentata soltanto se la conferma non è già arrivata dopo la risposta. Gli update continuano a essere consumati e networkTypeOther viene ripristinato. Non vengono modificati firewall, connessioni o protezioni di Windows.

La ricevuta distingue tentativo durante pending e perdita rete effettivamente osservata. Un invio già terminato non dimostra un'interruzione.

8 MiB è una policy diagnostica, non il massimo Telegram. capabilities.json può restringerla e fornire una capacità remota configurata:

    {"format_version":1,"local_probe_max_bytes":8388608,"remote_upload_max_bytes":null}

Nullo significa sconosciuto, non infinito. Una dimensione accettata non misura il massimo del servizio. Rifiuti server e build vengono riportati senza generalizzazioni. Nessun costo in Stars è autorizzato: paid_message_star_count=0 e allow_paid_broadcast=false.

## Sequenza reale da autorizzare

1. Login locale e verifica del canale dedicato scelto dall'utente.
2. Una probe da 64 KiB: conferma finale, ricerca server, download e hash.
3. Close e riapertura dello stesso profilo nella stessa Sandbox; nuovo download tramite ricevuta.
4. Cancellazione della sola cache e verifica del messaggio remoto.
5. Seconda probe da 4 MiB con interruzione TDLib di 1.500 ms, registrando se avviene realmente durante pending. Nessun reinvio automatico in caso di dubbio.
6. Cronologia paginata e cancellazione permanente delle sole due probe, tramite ricevute e verifica di update/ricerca.
7. Logout confermato, rimozione della chiave protetta e della copia temporanea delle credenziali, arresto della sola Sandbox di prova.

Questa sequenza reale è stata eseguita e registrata per lo spike #6. Le integrazioni ancora aperte in #5 e le successive issue del protocollo restano distinte da questa verifica diagnostica.
