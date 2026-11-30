# Termini Telegram e distribuzione di GramVault

Analisi del 30 novembre 2026 per [#46](https://github.com/Mik1810/GramVault/issues/46). Le sezioni seguenti distinguono quanto risulta dalle fonti, il comportamento del progetto e le valutazioni ancora necessarie.

## Perimetro e decisione corrente

GramVault è un client desktop Windows con TDLib, account utente e canale privato dedicato. Organizza documenti tramite un catalogo SQLite locale e documenti di controllo nel canale. Il maintainer ha scelto di valutare la distribuzione sulle fonti pubbliche. Il contatto con Telegram è escluso dal lavoro della #46.

La decisione finale sulla distribuzione a terzi resta da registrare. Il presente documento prepara quella decisione e non attesta l'approvazione del prodotto da parte di Telegram. I dubbi interpretativi vengono conservati nella valutazione e non costituiscono una richiesta obbligatoria di chiarimento esterno.

| Voce | Stato |
| --- | --- |
| Sviluppo e prove personali | Percorso già in corso |
| Contatto con Telegram | Escluso per scelta del maintainer |
| Modalità di distribuzione e pubblico destinatario | Da scegliere prima della release |
| Identità API della release | Da definire e verificare sul pacchetto |
| Valutazione finale dei punti contrattuali | Da registrare dal maintainer con esito e motivazione |

## Flussi verificabili nel progetto

| Passaggio | Dati e destinazione | Riferimenti locali |
| --- | --- | --- |
| Avvio | TDLib caricata da DLL locale. Credenziali API lette da un file locale, configurabile tramite `GRAMVAULT_ENV_FILE` | `apps/desktop/src/live.rs`, `crates/platform/src/credentials.rs` |
| Autenticazione | Telefono, codice ed eventuale password 2FA consegnati a TDLib per l'accesso a Telegram. Il profilo persistente consente il riavvio | `crates/app/src/live_session.rs`, `crates/app/src/profile.rs` |
| Sessione | Database e file TDLib sotto il profilo locale. La chiave del database è protetta con DPAPI su Windows | `crates/app/src/profile.rs`, `crates/platform/src/secrets.rs` |
| Scelta archivio | Account e canale selezionati e controllati prima delle scritture. Bootstrap pubblicato e riletto | `docs/validation/BOOTSTRAP_DISCOVERY.md` |
| Caricamento | File scelti dall'utente copiati nello staging, verificati e inviati come documenti. Conferma remota e commit precedono la visibilità nel catalogo | `docs/validation/GV-14.md`, `docs/validation/LIVE_VAULT.md` |
| Organizzazione | Nomi, albero, riferimenti, versioni e hash in SQLite. Eventi e checkpoint nel canale permettono la ricostruzione | `docs/PROTOCOL_V1.md`, `docs/RECOVERY.md` |
| Download e apertura | Byte da Telegram a cache locale, controllo SHA-256, copia separata aperta nel programma associato | `docs/CACHE.md` |
| Export | File e manifest su una destinazione scelta dall'utente, verificabili offline | `docs/FOLDERS.md`, `docs/RECOVERY.md` |
| Diagnostica | Log e ricevute personali locali. Un report allegato manualmente a una issue diventa un ulteriore flusso di dati | `docs/USER_GUIDE.md`, `docs/VALIDATION.md` |

La protezione DPAPI riguarda la chiave del database TDLib. Catalogo, staging, cache, copie aperte ed export richiedono protezione locale propria. Anche i metadati dell'organizzazione vengono pubblicati nei documenti di controllo. I file API locali devono essere esclusi da repository e pacchetti. Questa ricognizione dei flussi deve essere confrontata con il pacchetto finale di #28.

## Requisiti e dubbi sui termini

I termini API richiedono protezione dei dati, identità API propria, trasparenza sull'integrazione, marchio conforme e rispetto delle funzionalità Telegram. Il §1.3 parla delle funzioni fondamentali dei client. Il §3.3 richiede il supporto ai messaggi sponsorizzati nei canali. I termini prevedono sospensione dell'accesso in caso di violazioni non corrette. [Termini API Telegram](https://core.telegram.org/api/terms)

| Tema | Valutazione per GramVault | Azione per la release |
| --- | --- | --- |
| Client specializzato, §1.3 | L'explorer offre una parte delle funzioni Telegram. L'applicazione della clausola a questo perimetro resta incerta | Registrare la valutazione del maintainer e le eventuali modifiche richieste |
| Documenti accessibili | I payload sono documenti ordinari. La ricostruzione di albero e versioni richiede il protocollo GramVault | Descrivere entrambi i comportamenti nella guida |
| Annunci, §3.3 | Il testo riguarda i canali in generale. La documentazione pubblicitaria descrive invece quelli pubblici con almeno 1.000 iscritti | Valutare l'obbligo di supporto anche mantenendo il perimetro privato |
| Identità e marchio | Il nome GramVault evita il marchio Telegram. La presentazione dell'app e l'identità API del pacchetto richiedono verifica | Checklist #28 e documentazione #29 |
| Consenso operativo | Il prodotto deve rendere comprensibili invii, creazione canale e operazioni distruttive | Verificare i flussi utente prima della release |

L'assenza attesa di annunci nel canale privato non risolve, da sola, l'interpretazione dell'obbligo di supporto. Questa è una valutazione prudenziale del progetto. [Telegram Ad Platform](https://ads.telegram.org/getting-started)

Le credenziali ottenute per lo sviluppo personale restano configurate localmente. Per la release va documentata l'identità API scelta e la responsabilità della sua gestione. Chiedere agli utenti credenziali proprie non dimostra di per sé la conformità del prodotto. La documentazione ufficiale richiede un API ID proprio prima della pubblicazione e descrive monitoraggio e limitazioni contro gli abusi. [Creazione di un'app Telegram](https://core.telegram.org/api/obtaining_api_id)

Il §5.2(e) dei termini Bot Platform cita servizi esterni come i siti di cloud storage tra gli usi vietati. Il suo perimetro riguarda Bot Platform, bot e Mini App. GramVault usa TDLib con account utente. La valutazione del progetto è che questa clausola non basti, da sola, a stabilire l'ammissibilità di GramVault. Un eventuale passaggio ai bot richiederebbe una nuova analisi. [Termini Bot Platform](https://telegram.org/tos/bot-developers)

## Privacy e protezione dei dati

Telegram descrive la memorizzazione sui propri server dei documenti delle chat cloud. Il canale privato usato da GramVault appartiene a questo modello. La v1 conserva i payload senza cifratura applicativa end-to-end. Questa caratteristica deve essere visibile nelle informazioni iniziali e nella guida. [Privacy Telegram, §3.3.1](https://telegram.org/privacy/eu)

L'eccezione GDPR per attività esclusivamente personali o domestiche dipende dal contesto. La distribuzione del software e gli eventuali trattamenti del maintainer vanno valutati separatamente. Ricevere log, gestire assistenza o aggiungere telemetria può comportare trattamenti ulteriori. L'elaborazione locale non determina automaticamente l'esenzione. [GDPR, articolo 2 e considerando 18](https://eur-lex.europa.eu/eli/reg/2016/679/), [Commissione europea](https://commission.europa.eu/law/law-topic/data-protection/information-business-and-organisations/application-gdpr_en)

Prima della release, l'informativa deve identificare chi pubblica il prodotto e descrivere finalità, dati, destinatari, conservazione e contatti pertinenti ai trattamenti effettivi. L'analisi di ruoli, basi giuridiche ed eventuali trasferimenti deve seguire quei flussi. Per l'assistenza vanno definiti contenuto consentito dei report, redazione dei dati personali e tempi di cancellazione. Il testo finale dipende dalla modalità di distribuzione scelta.

Logout, pulizia della cache, cestino logico e cancellazione remota hanno effetti diversi. L'informativa deve spiegarli senza promettere che il logout cancelli documenti, cataloghi o copie già esportate. Le procedure esistenti sono in [RECOVERY.md](RECOVERY.md) e [CACHE.md](CACHE.md).

## Lavoro collegato e completamento

- **#28, pacchetto**. Verificare identità API, esclusione dei file personali, licenze e notice delle revisioni effettivamente distribuite, comprese le dipendenze native. Il registro è in [DEPENDENCIES.md](DEPENDENCIES.md).
- **#29, guida**. Documentare integrazione Telegram, autenticazione, dati locali e remoti, limiti di conservazione, export, logout e assistenza. Preparare l'informativa per il perimetro di release scelto.
- **#46, decisione**. Registrare data, versione del prodotto, pubblico destinatario, modalità di distribuzione, identità API, valutazione dei dubbi e condizioni tecniche residue. L'esito può essere procedere entro un perimetro motivato, rinviare o limitare la distribuzione. Un'eventuale accettazione del rischio non modifica i termini di Telegram.

La #46 si chiude quando il maintainer ha registrato questa decisione e ogni requisito residuo ha un owner nelle issue collegate. Il criterio non richiede un contatto o una risposta di Telegram. La chiusura della #46 resta distinta dalla verifica tecnica del pacchetto di #28.

## Fonti e limiti della verifica

Le fonti Telegram elencate sopra sono state consultate il 30 novembre 2026. La pagina della Commissione è risultata disponibile nei risultati del suo indice pubblico, mentre l'apertura diretta ha restituito HTTP 429. Il testo GDPR è stato riscontrato nei risultati EUR-Lex. Sono fonti per la ricognizione, non un parere individuale sul prodotto. Prima della distribuzione va aggiornata la verifica dei testi e del pacchetto effettivo.
