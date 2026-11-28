# Ponte tra core e GUI — GV-22 / #23

Codice: `apps/desktop/src/bridge.rs`. La specifica è nata per eframe, ma l'app usa Tauri con un frontend React: i principi restano gli stessi. Il modulo non usa tipi Tauri, quindi è testato su ogni piattaforma; lo strato IPC lo adatta.

## Principi

- **Nessun lavoro bloccante nel thread della UI**: le letture del catalogo passano già da `spawn_blocking` (`ipc.rs`), e il core gira sul runtime asincrono di Tauri.
- **Comandi**: ogni comando della UI riceve un `CommandId` e va in coda con `try_send`. Se la coda è piena la risposta è subito `Busy`: il click non blocca né l'input né il ridisegno. Durante la chiusura la risposta è `Closed`.
- **Accettazione e commit sono eventi distinti**: `Accepted` arriva quando l'intenzione è registrata, `Committed` quando l'evento è confermato e applicato, `Rejected` quando il comando fallisce, con un motivo breve.
- **Segnali leggeri**: il progresso è unito per comando e `Invalidated` dice quali viste sono superate. Una UI rimasta indietro sugli eventi chiede un refresh completo, perché perdere un evento non è un errore.
- **Generazione della vista**: ogni navigazione o ricerca incrementa la generazione, e una risposta di una generazione precedente non sostituisce la vista corrente (`ViewModel::accept`, `ViewGate`). Il frontend React già scarta le richieste superate annullando l'effetto precedente.
- **ViewModel**: contiene selezione per `NodeId`, cartella, ricerca, pagina, breadcrumb e operazioni pendenti, mai l'intero catalogo. La selezione si azzera al cambio di cartella.
- **Chiusura coordinata**: `shutdown` esegue in ordine i passi di chiusura (fermare i nuovi job, salvare lo stato, chiudere TDLib senza logout, chiudere il catalogo) entro un'unica scadenza. Se un passo resta bloccato viene interrotto e riportato; lo stato durevole permette alla partenza successiva di riprendere o riconciliare.

## Da fare

- Collegare il bus ai comandi Tauri di scrittura (rinomina, sposta, cestino, import, export) con le azioni di #25, inoltrare gli eventi al frontend con `emit` e agganciare `shutdown` alla chiusura della finestra.
- Avviare scheduler, `JobRunner` e `Reconciler` nel runtime desktop, insieme alla sessione TDLib, quando la GUI avrà il login.
