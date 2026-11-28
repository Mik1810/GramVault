# Stato consolidato di GramVault

Aggiornato il 26 novembre 2026 per i blocchi GV-15–GV-18 (milestone M4) e GV-19–GV-20 su `dev`. Questa pagina distingue implementazione verificata e funzioni ancora da realizzare. Il piano del prodotto completo è in PLAN.md. Le evidenze CI e di promozione sono collegate nelle issue.

## Lavoro integrato su main

| Issue | Consegna | Evidenze |
| --- | --- | --- |
| #1 | Perimetro e decisioni v1 | docs/validation/GV-00.md, PR #31 |
| #2 | Toolchain, TDLib e smoke Windows | docs/validation/GV-01.md, PR #32–33 |
| #3 | Workspace, configurazione, isolamento e lock | docs/validation/GV-02.md, PR #34 |
| #4 | Adattatore JSON TDLib ordinato | docs/validation/GV-03.md, PR #35 |
| #6 | Spike reale invio/download e lifecycle | docs/validation/GV-05.md, PR #38 |
| #7 | Identità di dominio, nomi Unicode v1 e precondizioni dell'albero | docs/validation/GV-06.md |
| #8 | Catalog actor SQLite, 15 tabelle, backup e migrazioni verificate | docs/validation/GV-07.md |
| #9 | Navigazione paginata, prefissi Unicode, cursori e breadcrumb | docs/validation/GV-08.md, PR #44 |
| #10 | Intenzioni, trasferimenti e outbox persistenti | docs/validation/GV-09.md, PR #45 |
| #11 | Formato remoto v1, parser e fixture | docs/validation/GV-10.md, PR #39 inclusa in #38 |
| #12 | Reducer v1, replay persistente e committer seriale | docs/validation/GV-11.md, PR #47 |
| #13 | Porta remota e recupero offline con fake persistente | docs/validation/GV-12.md |

La PR #37 contiene autenticazione, profili DPAPI e selezione canale. È stata unita alla catena di lavoro e poi inclusa su main dalla PR #38. La PR #40 con il README del prodotto è preservata. La PR #36 integra palette e sincronizzazione delle label.

Le PR precedenti #34, #35 e #37 erano state unite in branch intermedi: il merge #38, commit 7badfe43ce102ca80806a8d5ee5ae88f1e9e3317, porta su main l'intera implementazione e il protocollo #39.

Issue #1–4, #6–9 e #11 chiuse; #5 rimane aperta per i requisiti elencati sotto. I dieci branch remoti superati e i relativi branch locali sono stati rimossi dopo verifica di inclusione o equivalenza del merge. Dopo il consolidamento è stato creato dev: i branch persistenti sono main e dev. Un bundle Git di recupero e le copie di lavoro sono conservati localmente sotto .local/consolidation-20261106; i worktree storici sono detached, con i file preservati.

Procedura corrente: [sviluppo WSL e promozione dev → main](DEVELOPMENT_WORKFLOW.md), con tre skill locali per sviluppo, attese e merge.

## Verifiche

- Head consolidata 4a4b305: [Workspace checks](https://github.com/Mik1810/GramVault/actions/runs/42279957040) Linux e Windows passati; [smoke nativo Windows](https://github.com/Mik1810/GramVault/actions/runs/42279957453) passato, riutilizzando TDLib in cache.
- Prova personale autorizzata: due documenti sintetici, 65.536 e 4.194.304 byte; conferme finali, ricerca server, download SHA-256, riavvio, cache e perdita rete osservata. Entrambe le probe eliminate; logout, rimozione chiave protetta, copia temporanea delle credenziali rimossa e Sandbox fermata. Nessun vault inizializzato. Resoconto GV-05.
- Protocollo: schema wire, caption, hashing dei byte originali, limiti e checkpoint streaming con fixture. Il reducer v1 e il replay del catalogo sono verificati in GV-11 e GV-12.

## Requisiti ancora aperti

- **#5 autenticazione/selezione e #20 history:** pubblicazione di un solo bootstrap su un canale privato, rilettura dei byte e creazione del catalogo al seq 0 verificate con la CLI Windows. La prova ha richiesto di isolare la copia locale di upload prima della rilettura. Il codice su `dev` esegue questo passaggio quando trova il messaggio definitivo. Resta la scansione persistente con replay. La CLI locale ora riapre un vault con head avanzata (`open_vault`) o lo prende in carico da un'installazione nuova ricostruendolo dal canale (`adopt_vault`). Espone anche import, export verificato, checkpoint, verifica del restore e riconciliazione. Il 28 novembre la prova sul canale reale è riuscita: upload, export identico agli originali, checkpoint, restore con stessa head e stesso albero, riconciliazione pulita. Ha anche trovato e corretto quattro difetti invisibili al backend finto ([prova del vault reale](validation/LIVE_VAULT.md)). `StopJobs` ferma lo scheduler di #16 tramite `apply_session_effect`; l'inoltro dal runtime desktop arriva con #23. [Verifiche bootstrap](validation/BOOTSTRAP_DISCOVERY.md).
- **#14:** staging e deduplicazione completati e verificati su `dev`. [Verifiche GV-13](validation/GV-13.md).
- **#15:** percorso dati/evento verificato offline. Restano la verifica sul canale e i punti aperti del [resoconto GV-14](validation/GV-14.md).
- **#16:** scheduler con priorità stabile e anti-starvation, limiti per corsia, retry classificati con backoff e attese esatte del servizio, cancellazione idempotente e shutdown sicuro, verificati offline su `dev`. `StopJobs` della sessione ferma lo scheduler; resta l'avvio dal runtime desktop (#23). [Scheduler](SCHEDULER.md), [verifiche GV-15](validation/GV-15.md).
- **#17:** download con verifica SHA-256 e quarantena, cache LRU con lease e pin, riparazione dopo crash, export atomico con politiche di conflitto, copie aperte separate e apertura di sistema senza shell, verificati offline su `dev`. Il limite della cache di TDLib è implementato (rinviato durante i trasferimenti, file recenti protetti). Restano la prova con la sessione reale, la prova sul canale e il collegamento alla GUI. [Cache](CACHE.md), [verifiche GV-16](validation/GV-16.md).
- **#18:** rinomina e spostamento con validazione immediata, cestino e ripristino di cartelle come job persistenti in post-order e pre-order con lease sul sottoalbero, ripresa senza doppie operazioni e pausa su modifiche esterne, verificati offline su `dev` (migrazione 0007). Resta l'aggancio al runtime e alla UI. [Operazioni su file](FILE_OPERATIONS.md), [verifiche GV-17](validation/GV-17.md).
- **#19:** import incrementale con ripresa senza duplicati ed export indipendente con snapshot alla head, nomi mappati per Windows, manifest e verifica offline. Uscita M4 verificata offline: una cartella mista importata, scaricata e confrontata byte per byte. Le versioni conservate si possono includere nell'export e un export interrotto si riprende nella stessa cartella. Resta la prova su Windows reale. [Cartelle](FOLDERS.md), [verifiche GV-18](validation/GV-18.md).
- **#20:** scansione persistente della history (osservazioni e cursore nella stessa transazione, limite superiore per generazione, rilevamento delle pagine senza avanzamento), replay degli eventi in ordine di seq, documenti esterni da organizzare e lookup diretto per riferimenti noti, verificati offline su `dev`. Restano l'adattatore TDLib per `RemoteBackend` e la prova sul canale. [Scansione](HISTORY_SCAN.md), [verifiche GV-19](validation/GV-19.md).
- **#21:** checkpoint su comando in parti verificate, con la root pubblicata per ultima, e restore in un catalogo vuoto dopo la validazione completa, con fallback al checkpoint precedente o al bootstrap, rilevamento di duplicati e fork, arresto alla head coerente in caso di buco e apertura in sola lettura, verificati offline su `dev`. Restano la pubblicazione del catalogo ripristinato, il riferimento portabile e gli adattatori TDLib. [Checkpoint e restore](CHECKPOINT_RESTORE.md), [verifiche GV-20](validation/GV-20.md).
- **#22:** riconciliazione all'avvio e alla riconnessione: invii incerti risolti o lasciati ambigui, eventi confermati applicati, ricontrollo delle copie remote, cancellazioni dalla cache e permanenti distinte, sospensione con permessi persi e report di recupero, verificati offline su `dev`. Restano l'aggancio al runtime, la UI e la prova sul canale. [Riconciliazione](RECONCILE.md), [verifiche GV-21](validation/GV-21.md).
- **#23:** primitivi del ponte tra core e GUI: bus dei comandi limitato con `Busy` immediato, accettazione distinta dal commit, generazione delle viste, ViewModel e chiusura coordinata con scadenza, testati. Il runtime desktop ora avvia la sessione TDLib su un thread dedicato con il driver condiviso (`gramvault_app::driver`). Il pannello **Telegram e vault** offre accesso, scelta del canale, apertura o presa in carico del vault, import, export, checkpoint, verifica del restore e riconciliazione. Alla chiusura della finestra vault e TDLib vengono chiusi con una scadenza. Configurazione, coda dei risultati e validazione dei comandi sono testate. Con il vault aperto e la connessione disponibile, il driver completa da solo le operazioni in attesa: subito la prima volta, poi a distanza di almeno un minuto, con attesa che raddoppia dopo un errore fino a 15 minuti. Riprende anche i job di cestino e ripristino interrotti. Con `StopJobs` (permessi persi o logout) sospende il lavoro automatico fino al tentativo successivo. Restano la prova della finestra sulla sessione reale e una coda di trasferimenti che non blocchi i comandi durante un upload lungo. [Ponte](BRIDGE.md), [verifiche GV-22](validation/GV-22.md), [prototipo desktop](../apps/desktop/README.md).
- **#27:** prima tornata di misure con `tools/catalog-bench` (dataset deterministico): a 100.000 nodi elenco, ricerca e breadcrumb restano sotto 1,5 ms al p99; restore del checkpoint 6,5 s. Restano 1 milione di nodi, operazioni di scrittura e replay, RSS, UI e misure sul canale. [Verifiche GV-26](validation/GV-26.md).
- **#25:** prima parte delle azioni collegate al core. Quando il vault aperto nella sessione è quello mostrato, Esplora file offre Importa nella cartella corrente, Nuova cartella, Rinomina e Cestino del file selezionato ed Esporta. Ogni comando termina dopo la conferma dell'evento sul canale. Cestino e ripristino di cartelle avanzano come job, un elemento alla volta. Ci sono anche Apri (doppio click: download verificato e copia aperta con l'app associata), F2/Canc e la vista del cestino con Ripristina. Un click seleziona anche le cartelle, che ora si rinominano e si cestinano. Il trascinamento interno sposta file e cartelle. Offline le modifiche sono rifiutate subito e un avviso lo dice. Le intenzioni locali non ancora confermate sono contate a parte e si completano con un pulsante. Restano il trascinamento da Esplora risorse (su Windows richiede di scegliere tra drop nativo di Tauri e trascinamento HTML5) e il percorso completo dalla finestra sulla sessione reale. Comandi e validazione sono testati. Il ciclo con TDLib reale non è ancora provato dalla finestra.
- **#24, #26, #28–29:** viste, matrice di verifica e release seguono le rispettive specifiche.
- **#46:** chiarimento dei termini API per la distribuzione a terzi. La checklist di release comprende la prova di recupero e l'export indipendente.
- **#30:** backlog di estensioni, esterno alla prima release.

La CLI diagnostica è utilizzabile dagli sviluppatori. Il prototipo desktop Tauri legge cataloghi locali SQLite in sola lettura e mostra cartelle paginabili, breadcrumb, ricerca e dettagli. L'archivio dimostrativo è disponibile separatamente. Le operazioni Telegram dalla GUI e la sincronizzazione dal canale restano da implementare. [Avvio di Esplora file](../apps/desktop/README.md).

## Documenti e dati locali

docs/issues conserva le specifiche originali delle 30 issue; lo stato corrente è su GitHub. Le copie di lavoro obsolete sono state preservate prima della pulizia sotto .local/consolidation-20261106. Le prove personali, le credenziali e gli artefatti locali non sono pubblicati nel repository.
