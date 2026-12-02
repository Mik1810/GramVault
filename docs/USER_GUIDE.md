# Guida utente di GramVault

> **Stato**: GramVault è in sviluppo e non esiste ancora una versione da scaricare. Questa guida descrive il comportamento della prima release. Il motore (catalogo, trasferimenti, recupero) è implementato e verificato offline; l'interfaccia desktop per ora consente solo di sfogliare un catalogo. Le funzioni che la GUI non offre ancora sono indicate come tali.

## Cos'è

GramVault è un **file manager personale per un canale Telegram privato**. I file restano su Telegram come normali documenti, byte per byte. Cartelle, nomi e spostamenti vivono in un catalogo locale sul tuo PC, e ogni modifica viene registrata anche nel canale, così l'organizzazione si può ricostruire da zero.

Non è un servizio cloud con garanzie di conservazione e non è un backup.

## Prima di iniziare

- **Account Telegram personale e canale privato dedicato**: usa un canale nuovo, solo per GramVault. GramVault controlla che sia privato, che tu possa pubblicarci e che non contenga già un altro archivio.
- **Credenziali API**: ognuno usa il proprio `api_id` e `api_hash`, presi da my.telegram.org con il proprio account (API development tools → crea un'app). Si inseriscono al primo avvio, nella configurazione guidata. GramVault le salva nella cartella dati, nel file `telegram-api.protected`, cifrato con DPAPI per il tuo utente Windows: l'api_hash non è mai su disco in chiaro e non viene più mostrato. Per cambiarle: Impostazioni → Account e canale → «Cambia credenziali API», che fa uscire da Telegram e riapre la pagina delle credenziali. Se Telegram le rifiuta all'accesso, la configurazione torna da sola su quella pagina. Durante lo sviluppo un file `.env` (`GRAMVAULT_ENV_FILE` o `telegram-api.env` nella cartella dati) ha la precedenza e non viene mai sovrascritto. La decisione è in [TELEGRAM_TERMS.md](TELEGRAM_TERMS.md#decisione-del-2-dicembre-2026).
- **Configurazione guidata**: al primo avvio una finestra con cinque sezioni (Benvenuto, Credenziali API, Accesso, Archivio, Pronto) e i pulsanti Indietro e Avanti. Benvenuto dice che GramVault usa l'API di Telegram e non è affiliato, che i file non sono cifrati end-to-end e che Telegram cancella gli account inattivi. Agli avvii successivi l'app riapre direttamente l'archivio; dopo un'uscita da Telegram riparte da Accesso.
- **Nessuna cifratura applicativa nella v1**: un canale privato non è una chat segreta e Telegram può leggerne i contenuti. Non usare GramVault per dati sensibili.
- **Spazio su disco**: servono spazio per lo staging dei caricamenti, per la cache dei file scaricati (con un budget LRU configurabile) e per le copie aperte. La cache di TDLib viene limitata a parte. L'uso aggregato è visibile nell'app.
- **Account**: un account inattivo può essere cancellato da Telegram insieme ai suoi file, dopo 18 mesi con le impostazioni predefinite. Controlla la durata dell'auto-distruzione nelle impostazioni di Telegram.

## Stati che vedrai

| Stato | Significato |
| --- | --- |
| **In attesa** | L'operazione è registrata sul PC e non è ancora nel canale. Sopravvive a un riavvio |
| **Incerto** | Un invio è partito ma la risposta non è arrivata. GramVault cerca la ricevuta e non reinvia alla cieca |
| **Confermato** | L'evento è nel canale ed è stato applicato al catalogo. Solo da qui il file fa parte dell'archivio |
| **Raggiungibile / mancante / inaccessibile / sconosciuto** | Stato della copia del file nel canale, verificato per riferimento |
| **Verificato** | I byte sono stati letti per intero e corrispondono allo SHA-256 registrato |

La **head coerente** è l'ultima modifica confermata della catena senza buchi. Se un evento manca, l'archivio si ferma lì e passa in sola lettura, con una spiegazione.

## Uso quotidiano

- **Importare**: trascina file o cartelle. Le cartelle vengono importate in modo riprendibile: link e nomi non validi vengono saltati con un motivo, e un'interruzione non crea duplicati. *GUI: non ancora disponibile.*
- **Aprire un file**: GramVault scarica il file, lo verifica e ne apre una **copia** con il programma di sistema. Modificare la copia non aggiorna l'archivio: per salvare le modifiche reimportala come nuova versione. *GUI: non ancora disponibile.*
- **Rinominare, spostare, cestinare, ripristinare**: rinomina e spostamento cambiano solo il catalogo, senza ricaricare file. Cestinare o ripristinare una cartella è un lavoro a più passi, riprendibile: finché è in corso, quella parte dell'albero è bloccata. Se il nome originale è stato riusato, al ripristino ti viene chiesto un altro nome. *GUI: non ancora disponibile.*
- **Esportare**: l'export crea una normale cartella con i file verificati e un manifest `gramvault-export.json`, utilizzabile senza GramVault. I nomi non validi su Windows vengono adattati e la modifica viene registrata nel manifest. Un export interrotto si riprende nella stessa cartella. *GUI: non ancora disponibile.*
- **Lavori a più elementi**: import, export, cestino e ripristino di cartelle possono finire in modo parziale. Il riepilogo indica cosa è riuscito, cosa è stato saltato e cosa resta da riprendere.

## Backup

Il catalogo e i checkpoint nel canale permettono di ricostruire **l'organizzazione**, non sono una copia dei tuoi **byte**. Per i dati che contano:

1. esegui periodicamente un export completo su un altro disco;
2. conserva insieme la cartella esportata e il suo manifest;
3. verificala con la verifica offline dell'export, che non usa né SQLite né Telegram.

Il catalogo locale viene salvato con la Backup API di SQLite prima di ogni migrazione. Per sostituire un catalogo usa solo la procedura di restore, che verifica la copia prima di pubblicarla.

## Un solo PC in scrittura

Il protocollo v1 non ha un lock distribuito: un archivio va modificato da un solo PC alla volta. Prima di spostare il writer su un altro PC segui la procedura in [RECOVERY.md](RECOVERY.md).

## Recupero

Le procedure per riavvio, invio incerto, catalogo o sessione persi, file cancellato da Telegram e cambio di PC sono in [RECOVERY.md](RECOVERY.md).
