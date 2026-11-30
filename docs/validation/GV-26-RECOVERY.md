# Prova reale di recupero (#26, 29 novembre 2026)

Prova minima di #26 sul canale reale: interruzione fra la conferma remota di un evento e la sua applicazione in SQLite, poi ripartenza su un'installazione nuova, con dati e sessione Telegram nuovi, ed export verificato senza rete. Autorizzata dall'utente il 29 novembre: stesso canale e stesso vault della [prova del 28](LIVE_VAULT.md), un file sintetico, nessuna cancellazione. ID di account, canale e vault restano nei report locali.

## Ambiente

- CLI Windows compilata in locale dalla head `dev` di questa prova, con le DLL TDLib del bundle CI verificato già in uso.
- Punto di interruzione: `GRAMVAULT_FAILPOINT=event_confirmed@2`. Il processo termina con `abort` subito dopo la conferma su Telegram del secondo evento e prima che SQLite lo applichi. Il punto è nel commit diretto e nella conferma trovata in history. Senza la variabile non fa nulla.
- Dati: una cartella e un file casuale da 256 KiB (SHA-256 `cbdd141a…5f61ea`).

## Passi ed esiti

| Passo | Esito |
| --- | --- |
| Stato iniziale (vecchia installazione) | Head 13, nessuna operazione in sospeso |
| `import_folder` con il punto di interruzione | Evento della cartella applicato (seq 14). Evento del file (seq 15) inviato e confermato su Telegram, poi il processo termina |
| Catalogo dopo l'interruzione, letto in sola lettura | Head 14; l'operazione del file è in `event_sending` |
| Installazione nuova: login da terminale, cartella dati vuota | Sessione Telegram nuova, nessun catalogo |
| `check_bootstrap` e `adopt_vault` | Bootstrap verificato; catalogo ricostruito dal bootstrap con 15 eventi applicati, nessun rifiutato, nessun evento irrisolto. Head 15, hash `bbbff583…6d610d` |
| `export_vault` dall'installazione nuova | 15 voci scritte e verificate con il manifest, export completo |
| Confronto del file | Lo SHA-256 del file esportato coincide con l'originale |
| Verifica senza rete | Uno script indipendente rilegge manifest e file dal disco: 15 voci su 15 corrette, head 15 con lo stesso hash |
| Vecchia installazione riavviata senza punto di interruzione | All'apertura head 14 e un'operazione in sospeso. Dopo il completamento head 15, stesso hash della nuova installazione, nessuna operazione in sospeso |
| `reconcile` sulla vecchia installazione | Accesso ok, 9 eventi già applicati, nessuno da applicare, nessun invio incerto, nessun dato orfano |

L'evento interrotto è stato applicato una sola volta in entrambe le installazioni: la head è 15, non 16, e l'hash della catena coincide.

## Limiti

- La verifica dell'export usa solo file locali: lo script non apre connessioni. La rete del PC non è stata staccata, e il proprietario del progetto ha accettato la verifica come prova offline.
- Il restore è partito dal bootstrap con il replay di tutti gli eventi, non dal checkpoint a seq 6.
- I messaggi sintetici restano sul canale per revisione fino a una richiesta esplicita di pulizia.
