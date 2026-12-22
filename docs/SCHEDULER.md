# Scheduler, retry e cancellazione — GV-15 / #16

Il modulo `crates/app/src/transfers/{scheduler,retry,cancel}.rs` esegue le operazioni di un vault leggendo sempre lo stato persistito. Le transizioni e gli effetti remoti restano nei servizi esistenti: `UploadService` per i dati e `Committer` per gli eventi. Entrambi registrano un `Begin*` in SQLite prima di inviare.

## Coda

- All'avvio `rebuild` scorre `pending_operations` a pagine da 1000 e ricarica ogni operazione. Dopo ogni job lo scheduler rilegge l'operazione dal catalogo e la ricolloca: lo stato in memoria non è mai la fonte di verità, e un riavvio ricostruisce la stessa coda.
- La collocazione deriva da `next_step()`. La copia nello staging con il suo hashing va nella corsia **Stage**, un file alla volta. La validazione dei metadati, e i file che hanno già la copia, vanno nella corsia **Prepare**. Invio e riconciliazione dei dati vanno nella corsia **Upload**. Freeze, invio, riconciliazione e applicazione degli eventi passano dal committer seriale, uno per vault. La corsia **Download** esiste per #17 ma non riceve ancora job.
- Ogni corsia ha una `BinaryHeap` con chiave deterministica: priorità più alta, poi `created_at` più vecchio, poi ID più piccolo. È lo stesso ordine di `reserve()` nel catalogo. La priorità è `transfers.priority` (1–32, il valore più alto è più urgente). Le operazioni senza trasferimento valgono 1.
- Contro la starvation, ogni `fairness`-esima estrazione (default 4) prende il job più vecchio, qualunque sia la sua priorità.
- Le voci sostituite o dimenticate vengono scartate pigramente tramite un numero di generazione. Lo stesso job non parte mai due volte.
- La concorrenza è limitata da semafori distinti per corsia: Prepare 2, Stage 1, Upload 3, Download 3. Un job tiene il permesso solo mentre è in esecuzione, quindi migliaia di operazioni in coda non aprono migliaia di file.
- I job sono future del task dello scheduler, non task `'static` separati. Così il trasporto può prendere in prestito la sessione TDLib viva (`TdDocuments<'a>`), che comunque serializza le richieste. L'hashing gira su thread bloccanti dedicati. Un panic in un job interrompe lo scheduler invece di essere isolato.

## Spazio nello staging

Lo staging ha un budget (due volte il limite di un documento). Un file che ora non ci sta non fallisce: l'operazione si parcheggia (`Space`) senza cambiare lo stato salvato, e la corsia Stage resta chiusa fino al giro dopo, così un file grande non viene scavalcato dai piccoli. Si aspetta solo se il file ci starebbe una volta rimosse le copie che qualcosa rimuoverà davvero; altrimenti l'errore è `disk_budget`, come quando il file supera il budget.

| Byte nello staging | Li libera |
| --- | --- |
| Copie ed eventi di operazioni completate | la pulizia a inizio e fine giro |
| Copie di operazioni chiuse senza alcun invio | la stessa pulizia |
| Copie `.part` non pubblicate | la stessa pulizia |
| Parti già inviate rimaste su disco | l'operazione stessa, prima della parte successiva |
| Copie di operazioni in corso | la loro conferma |
| Copie di invii falliti o annullati con un possibile effetto remoto, file ignoti | nessuno: restano |

Una copia che la pulizia non riesce a rimuovere conta come occupata, quindi nessuno la aspetta. Tutti gli `Stager` della stessa cartella condividono un blocco: la pulizia non tocca una copia in scrittura.

Un file in parti con una parte da inviare passa prima dei file nuovi, anche dopo la ricostruzione della coda. Con una sola copia alla volta, l'hashing di un file molto grande ritarda quelli in coda dietro di lui.

Un invio rimasto in verifica continua a occupare spazio: i file che lo aspettano restano in coda finché non viene risolto o annullato, ma non chiudono la corsia Stage, quindi quelli che ci stanno passano.

## Attese senza polling

- `retry_wait` usa `retry_due_ms` come scadenza autoritativa. Il timer non rilascia un job prima di quella scadenza e `ResumeRetry` rifiuta comunque un'esecuzione anticipata.
- Le riconciliazioni senza esito vengono ripetute ogni `reconcile_ms` (default 15 s). Una ricerca vuota non autorizza mai un nuovo invio.
- Le operazioni bloccate da dipendenze o da un peer che carica lo stesso contenuto restano parcheggiate. Vengono ricaricate quando un commit va a buon fine o quando termina un job della corsia Upload. Come rete di sicurezza c'è un controllo ogni 60 s.
- Il ciclo `run` aspetta il primo tra timer, completamento di un job e richiesta della UI (`SchedulerHandle::refresh`). Non fa busy loop.

## Retry

| Classe | Codici | Comportamento |
| --- | --- | --- |
| Terminale | `permissions`, `precondition`, `source_changed`, `disk_budget`, `invalid_data` | Prima dell'evento: `failed`, nessun retry automatico |
| Transitoria | `network` | Backoff esponenziale, base 1 s, tetto 5 min, *equal jitter* deterministico per operazione e tentativo |
| Attesa del servizio | `rate_limited` | Esattamente alla scadenza indicata, mai prima |

Per gli errori transitori vale comunque la scadenza più tarda tra quella del servizio e il backoff. Un evento già congelato è un impegno nella catena: non può fallire localmente. Anche un codice terminale viene quindi ritentato con il backoff limitato, e il codice resta visibile in `last_error`.

TDLib gestisce da sé i flood wait di una richiesta pendente. La policy interviene solo dopo un esito che TDLib ha riportato come definitivo, così lo stesso invio non viene ritentato due volte. Gli esiti ambigui non passano dalla policy: vanno in riconciliazione.

## Cancellazione

`CancelService::cancel` è idempotente:

| Stato | Esito |
| --- | --- |
| Nessun evento assegnato | `Cancelled`. `remote_copy_possible` segnala un invio dati forse pubblicato: la copia orfana resta tracciata e non viene cancellata |
| Evento congelato o invio ambiguo | `PendingReconciliation`. Viene registrato solo `cancel_requested`: la catena si riconcilia e l'operazione può completarsi |
| `complete` | `AlreadyComplete`. La history non si annulla: un'eventuale modifica inversa, come il cestino, è una nuova operazione |
| `cancelled` / `failed` | Nessuna nuova transizione |

Un job nelle corsie Prepare o Stage riceve un segnale e può fermarsi a metà, perché lo staging non ha effetti remoti. Un invio in corso non viene interrotto: il suo esito viene registrato e risolto dalle transizioni esistenti.

## Spegnimento

`SchedulerHandle::shutdown` ferma l'avvio di nuovi job e scarta i future in volo. Il loro stato durevole permette di riprenderli: un invio senza esito registrato resta `data_sending` o in outbox `sending` e alla riapertura viene riconciliato, non reinviato alla cieca.

## Progresso

`ProgressCoalescer` limita gli aggiornamenti della UI a uno ogni 100 ms per operazione, più quelli forzati ai cambi di fase. La persistenza resta governata da `ProgressGate` (500 ms, scelto in GV-09). Le transizioni di fase vengono salvate subito.

## Confini

- `SchedulerHandle::apply_session_effect` traduce l'effetto `StopJobs` della sessione (#5: logout, chiusura, account cambiato) nello spegnimento dello scheduler. Il runtime desktop che inoltra gli effetti di `LiveSession::take_effect` arriva con #23.
- La riconciliazione degli upload cancellati con copia remota sconosciuta resta a #22.
- I job di download arrivano con #17.
