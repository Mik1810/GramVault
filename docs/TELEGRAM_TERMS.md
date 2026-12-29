# Termini Telegram e distribuzione di GramVault

Analisi del 30 novembre 2026 per [#46](https://github.com/Mik1810/GramVault/issues/46). Le sezioni seguenti distinguono quanto risulta dalle fonti, il comportamento del progetto e le valutazioni ancora necessarie.

## Perimetro e decisione corrente

GramVault è un client desktop Windows con TDLib, account utente e canale privato dedicato. Organizza documenti tramite un catalogo SQLite locale e documenti di controllo nel canale. Il maintainer ha scelto di valutare la distribuzione sulle fonti pubbliche. Il contatto con Telegram è escluso dal lavoro della #46.

La decisione del maintainer è registrata il 2 dicembre 2026 nella sezione [Decisione](#decisione-del-2-dicembre-2026). Il documento non attesta l'approvazione del prodotto da parte di Telegram.

| Voce | Stato |
| --- | --- |
| Sviluppo e prove personali | Percorso già in corso |
| Contatto con Telegram | Escluso per scelta del maintainer |
| Modalità di distribuzione e pubblico destinatario | Pubblica e gratuita, per chiunque scarichi il pacchetto |
| Identità API della release | Credenziali proprie di ogni utente, inserite al primo avvio |
| Licenza | AGPL-3.0-or-later |
| Valutazione finale dei punti contrattuali | Registrata il 2 dicembre 2026 |

## Decisione del 2 dicembre 2026

Decisione del maintainer per la v1, con le motivazioni.

**Distribuzione.** Repository e pacchetti sono pubblici: chiunque può scaricare e usare GramVault. Il progetto è gratuito e non commerciale. Non ci sono pagamenti, abbonamenti, pubblicità, donazioni legate a funzioni o raccolta di dati, quindi il §3.2 sulla monetizzazione non ha nulla da dichiarare.

**Licenza.** [AGPL-3.0-or-later](../LICENSE). Chi ridistribuisce una versione modificata, anche come servizio, deve pubblicarne il sorgente. La licenza non vieta di vendere copie: nessuna licenza libera lo fa. Rende però difficile chiudere o rivendere il progetto come prodotto proprietario. È compatibile con le dipendenze adottate (MIT, Apache-2.0, BSL-1.0 di TDLib, licenze compatibili delle librerie native elencate in [DEPENDENCIES.md](DEPENDENCIES.md)).

**Identità API (§2.1).** Il pacchetto non contiene api_id né api_hash. Al primo avvio ogni utente inserisce le proprie credenziali, ottenute su my.telegram.org con il proprio numero. Così ogni installazione usa un'identità API dell'utente, come richiede il §2.1, e un eventuale limite o blocco riguarda solo quella identità. L'api_hash resta nel profilo locale protetto con DPAPI. Il file `.env` resta solo per lo sviluppo. Altri progetti simili seguono la stessa strada: tg-drive (AGPL-3.0, `td auth setup`), TeleDrive (Apache-2.0) e Telegram-Drive (credenziali nel gestore di credenziali del sistema). Teldrive include invece credenziali pubbliche, che il §2.1 e il limite `API_ID_PUBLISHED_FLOOD` sconsigliano.

**Funzioni fondamentali (§1.3, §1.4).** Valutato soddisfatto. GramVault non sostituisce un client di messaggistica e non toglie né altera funzioni di Telegram: usa un canale privato dell'utente come contenitore. I file restano normali documenti, visibili e scaricabili anche dai client ufficiali. GramVault non interferisce con il funzionamento di Telegram e rispetta le attese richieste (FLOOD_WAIT).

**Messaggi sponsorizzati (§3.3).** Rischio residuo accettato. GramVault legge solo il canale privato scelto dall'utente. Secondo la documentazione pubblicitaria di Telegram gli annunci compaiono nei canali pubblici con almeno 1.000 iscritti, quindi nel perimetro di GramVault non ci sono annunci da mostrare. Se Telegram chiedesse il supporto, il §4 concede 10 giorni per adeguarsi.

> Nota del 29 dicembre 2026: con l'importazione dai Messaggi salvati GramVault può leggere anche quella chat. La lettura è spenta finché l'utente non la attiva in Impostazioni, Account; poi avviene solo quando apre «Carica», «Messaggi salvati» e per i file che sceglie. Se la spegne, il programma rifiuta di leggerla e annulla l'importazione in corso. È la chat dell'utente con se stesso, non un canale. Il maintainer ha rivisto la valutazione sopra il 29 dicembre 2026 e la conferma anche per questa chat.
>
> Aggiunta del 29 dicembre 2026, confermata dal maintainer: con «Importa i nuovi file da solo», un secondo interruttore spento all'inizio, GramVault legge i messaggi arrivati nei Messaggi salvati dopo l'accensione anche senza che l'utente apra l'elenco, mentre l'archivio scelto è aperto, e ne importa i file. Non scrive, non modifica e non segna come letto niente in quella chat.

**Trasparenza e marchio (§2.2–§2.4).** L'app e la guida dichiarano in modo visibile che GramVault usa l'API di Telegram, che non è un'app ufficiale e che non è affiliata a Telegram. Il nome non contiene «Telegram» e il logo di Telegram non compare nell'icona, nel pacchetto o nell'interfaccia.

**Privacy.** I file vanno sui server di Telegram senza cifratura end-to-end: la guida lo dice prima del primo caricamento. Telegram cancella gli account inattivi con tutti i dati, per default dopo 18 mesi e con un periodo configurabile dall'utente in Telegram. La guida chiarisce che è una regola di Telegram, non di GramVault. GramVault non ha server propri, non raccoglie telemetria e non riceve dati degli utenti: un report diventa un trattamento solo se l'utente lo allega volontariamente a una issue.

**Requisiti residui.** Ogni requisito tecnico ha un owner:

| Requisito | Issue |
| --- | --- |
| Configurazione guidata delle credenziali al primo avvio al posto del `.env`, api_hash protetto con DPAPI (fatto il 2 dicembre) | #28 |
| LICENSE e notice delle dipendenze nel pacchetto | #28 |
| Icona, nome e schermata iniziale conformi ai §2.2–§2.4 | #28 |
| Guida: uso dell'API di Telegram, credenziali, privacy, account inattivi, licenza | #29 |

## Flussi verificabili nel progetto

| Passaggio | Dati e destinazione | Riferimenti locali |
| --- | --- | --- |
| Avvio | TDLib caricata da DLL locale. Credenziali API inserite dall'utente nella configurazione guidata e salvate cifrate con DPAPI (`telegram-api.protected`); in sviluppo un file `.env` locale, configurabile tramite `GRAMVAULT_ENV_FILE` | `apps/desktop/src/live.rs`, `crates/platform/src/credentials.rs` |
| Autenticazione | Telefono, codice ed eventuale password 2FA consegnati a TDLib per l'accesso a Telegram. Il profilo persistente consente il riavvio | `crates/app/src/live_session.rs`, `crates/app/src/profile.rs` |
| Sessione | Database e file TDLib sotto il profilo locale. La chiave del database è protetta con DPAPI su Windows | `crates/app/src/profile.rs`, `crates/platform/src/secrets.rs` |
| Scelta archivio | Account e canale selezionati e controllati prima delle scritture. Bootstrap pubblicato e riletto | `docs/validation/BOOTSTRAP_DISCOVERY.md` |
| Caricamento | File scelti dall'utente copiati nello staging, verificati e inviati come documenti. Conferma remota e commit precedono la visibilità nel catalogo | `docs/validation/GV-14.md`, `docs/validation/LIVE_VAULT.md` |
| Importazione dai Messaggi salvati | Elenco letto da Telegram su richiesta. File scelti scaricati in una copia locale temporanea, poi caricati come gli altri. Originali mai modificati | `crates/app/src/vault/saved.rs`, `crates/telegram/src/saved.rs` |
| Organizzazione | Nomi, albero, riferimenti, versioni e hash in SQLite. Eventi e checkpoint nel canale permettono la ricostruzione | `docs/PROTOCOL_V1.md`, [guida: recupero](https://mik1810.github.io/GramVault/guide/recovery) |
| Download e apertura | Byte da Telegram a cache locale, controllo SHA-256, copia separata aperta nel programma associato | `docs/CACHE.md` |
| Export | File e manifest su una destinazione scelta dall'utente, verificabili offline | `docs/FOLDERS.md`, [guida: backup ed export](https://mik1810.github.io/GramVault/guide/backup) |
| Diagnostica | Log e ricevute personali locali. Un report allegato manualmente a una issue diventa un ulteriore flusso di dati | [privacy](https://mik1810.github.io/GramVault/privacy), `docs/VALIDATION.md` |

La protezione DPAPI riguarda la chiave del database TDLib. Catalogo, staging, cache, copie aperte ed export richiedono protezione locale propria. Anche i metadati dell'organizzazione vengono pubblicati nei documenti di controllo. I file API locali devono essere esclusi da repository e pacchetti. Questa ricognizione dei flussi deve essere confrontata con il pacchetto finale di #28.

## Requisiti e dubbi sui termini

I termini API richiedono protezione dei dati, identità API propria, trasparenza sull'integrazione, marchio conforme e rispetto delle funzionalità Telegram. Il §1.3 parla delle funzioni fondamentali dei client. Il §3.3 richiede il supporto ai messaggi sponsorizzati nei canali. I termini prevedono sospensione dell'accesso in caso di violazioni non corrette. [Termini API Telegram](https://core.telegram.org/api/terms)

| Tema | Valutazione per GramVault | Azione per la release |
| --- | --- | --- |
| Client specializzato, §1.3 | L'explorer offre una parte delle funzioni Telegram, senza toglierne o alterarne nessuna. Valutato soddisfatto il 2 dicembre 2026 | Nessuna modifica richiesta |
| Documenti accessibili | I payload sono documenti ordinari. La ricostruzione di albero e versioni richiede il protocollo GramVault | Descrivere entrambi i comportamenti nella guida |
| Annunci, §3.3 | Il testo riguarda i canali in generale. La documentazione pubblicitaria descrive invece quelli pubblici con almeno 1.000 iscritti | Rischio residuo accettato il 2 dicembre 2026, perimetro solo privato |
| Identità e marchio | Il nome GramVault evita il marchio Telegram. La presentazione dell'app e l'identità API del pacchetto richiedono verifica | Checklist #28 e documentazione #29 |
| Consenso operativo | Il prodotto deve rendere comprensibili invii, creazione canale e operazioni distruttive | Verificare i flussi utente prima della release |

L'assenza attesa di annunci nel canale privato non risolve, da sola, l'interpretazione dell'obbligo di supporto. Questa è una valutazione prudenziale del progetto. [Telegram Ad Platform](https://ads.telegram.org/getting-started)

Le credenziali ottenute per lo sviluppo personale restano configurate localmente. Per la release l'identità API è dell'utente (vedi la decisione sopra). Chiedere agli utenti credenziali proprie non dimostra di per sé la conformità del prodotto. La documentazione ufficiale richiede un API ID proprio prima della pubblicazione e descrive monitoraggio e limitazioni contro gli abusi. [Creazione di un'app Telegram](https://core.telegram.org/api/obtaining_api_id)

Il §5.2(e) dei termini Bot Platform cita servizi esterni come i siti di cloud storage tra gli usi vietati. Il suo perimetro riguarda Bot Platform, bot e Mini App. GramVault usa TDLib con account utente. La valutazione del progetto è che questa clausola non basti, da sola, a stabilire l'ammissibilità di GramVault. Un eventuale passaggio ai bot richiederebbe una nuova analisi. [Termini Bot Platform](https://telegram.org/tos/bot-developers)

## Privacy e protezione dei dati

Telegram descrive la memorizzazione sui propri server dei documenti delle chat cloud. Il canale privato usato da GramVault appartiene a questo modello. La v1 conserva i payload senza cifratura applicativa end-to-end. Questa caratteristica deve essere visibile nelle informazioni iniziali e nella guida. [Privacy Telegram, §3.3.1](https://telegram.org/privacy/eu)

L'eccezione GDPR per attività esclusivamente personali o domestiche dipende dal contesto. La distribuzione del software e gli eventuali trattamenti del maintainer vanno valutati separatamente. Ricevere log, gestire assistenza o aggiungere telemetria può comportare trattamenti ulteriori. L'elaborazione locale non determina automaticamente l'esenzione. [GDPR, articolo 2 e considerando 18](https://eur-lex.europa.eu/eli/reg/2016/679/), [Commissione europea](https://commission.europa.eu/law/law-topic/data-protection/information-business-and-organisations/application-gdpr_en)

Prima della release, l'informativa deve identificare chi pubblica il prodotto e descrivere finalità, dati, destinatari, conservazione e contatti pertinenti ai trattamenti effettivi. L'analisi di ruoli, basi giuridiche ed eventuali trasferimenti deve seguire quei flussi. Per l'assistenza vanno definiti contenuto consentito dei report, redazione dei dati personali e tempi di cancellazione. Il testo finale dipende dalla modalità di distribuzione scelta.

Logout, pulizia della cache, cestino logico e cancellazione remota hanno effetti diversi. L'informativa deve spiegarli senza promettere che il logout cancelli documenti, cataloghi o copie già esportate. Dal 3 dicembre lo fanno la [pagina privacy](https://mik1810.github.io/GramVault/privacy) del sito della guida («Removing everything») e le pagine [recupero](https://mik1810.github.io/GramVault/guide/recovery) e [trash](https://mik1810.github.io/GramVault/guide/trash); i dettagli tecnici della cache sono in [CACHE.md](CACHE.md).

## Lavoro collegato e completamento

- **#28, pacchetto**. Verificare identità API, esclusione dei file personali, licenze e notice delle revisioni effettivamente distribuite, comprese le dipendenze native. Il registro è in [DEPENDENCIES.md](DEPENDENCIES.md).
- **#29, guida**. Documentare integrazione Telegram, autenticazione, dati locali e remoti, limiti di conservazione, export, logout e assistenza. Preparare l'informativa per il perimetro di release scelto.
- **#46, decisione**. Registrata il 2 dicembre 2026 per la v1: distribuzione pubblica e gratuita, AGPL-3.0-or-later, credenziali API dell'utente, rischio residuo del §3.3 accettato. L'accettazione del rischio non modifica i termini di Telegram.

La #46 è chiusa con questa decisione: ogni requisito residuo ha un owner in #28 o #29. Il criterio non richiedeva un contatto o una risposta di Telegram. La verifica tecnica del pacchetto resta in #28.

## Fonti e limiti della verifica

Le fonti Telegram elencate sopra sono state consultate il 30 novembre 2026. La pagina della Commissione è risultata disponibile nei risultati del suo indice pubblico, mentre l'apertura diretta ha restituito HTTP 429. Il testo GDPR è stato riscontrato nei risultati EUR-Lex. Sono fonti per la ricognizione, non un parere individuale sul prodotto. Prima della distribuzione va aggiornata la verifica dei testi e del pacchetto effettivo.
