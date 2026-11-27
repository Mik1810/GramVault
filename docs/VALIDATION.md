# Validazione

Riepilogo delle verifiche eseguite fino all'head `dev` del 27 novembre 2026. I dettagli e i comandi sono nei resoconti `docs/validation/GV-*.md`. Qui compaiono solo esiti effettivamente ottenuti; gli obiettivi non ancora misurati sono elencati a parte.

## Come si esegue

    bash scripts/check-dev.sh            # fmt, clippy -D warnings, test del workspace, verificatore dei bundle
    bash scripts/check-dev.sh <package>  # controllo mirato

In CI, a ogni push su `dev`: Workspace checks su Linux e Windows, e smoke nativo TDLib su Windows quando servono.

## Esiti

| Blocco | Ambito | Ambiente | Esito |
| --- | --- | --- | --- |
| GV-00…GV-03 | Decisioni, toolchain, workspace, adattatore TDLib | WSL, CI Linux/Windows, smoke nativo | Passato |
| GV-05 | Invio e download reali, ciclo di vita della sessione | Canale personale autorizzato, Sandbox Windows | Passato (2 documenti sintetici) |
| Bootstrap | Pubblicazione e rilettura del bootstrap | CLI Windows, canale privato dedicato | Passato |
| GV-06…GV-12 | Dominio, catalogo, navigazione, outbox, protocollo, reducer, backend simulato | WSL, CI | Passato |
| GV-13, GV-14 | Staging, deduplicazione, upload e commit | WSL, CI; prova sul canale non fatta | Passato offline |
| GV-15 | Scheduler, retry, cancellazione | WSL, CI | Passato offline |
| GV-16 | Download, cache, export, apertura | WSL, CI Windows | Passato offline |
| GV-17 | Rinomina, spostamento, cestino e ripristino | WSL, CI | Passato offline |
| GV-18 | Import ed export di cartelle, uscita M4 | WSL, CI | Passato offline |
| GV-19 | Scansione della history e replay | WSL, CI | Passato offline |
| GV-20 | Checkpoint e restore | WSL, CI | Passato offline |
| GV-21 | Riconciliazione e report | WSL, CI | Passato offline |
| GV-22 | Primitivi del ponte core/GUI | WSL, CI | Passato offline |
| GV-26 | Misure del catalogo locale (10.000 e 100.000 nodi) | WSL2, build release | Registrate, vedi GV-26 |

"Passato offline" vuol dire: catalogo SQLite reale con il backend Telegram simulato e persistente, senza account né canale.

## Non ancora eseguito

- Prova completa sul canale reale: upload, eventi, scansione, checkpoint, restore e riconciliazione con l'adattatore TDLib (#15, #20, #21, #22, #26).
- Installazione pulita e pacchetto Windows (#28); blocchi di condivisione, nomi riservati e percorsi lunghi su Windows reale (#26).
- Interfaccia: viste e azioni (#24, #25); frame e RSS (#27).
- Misure a 1 milione di nodi, operazioni di scrittura e replay, file grandi, costo sul canale (#27).
- Esito del chiarimento sui termini di Telegram (#46).

## Checklist prima della release

- [ ] Workspace pulito da segreti e dati personali.
- [ ] Test unitari e di integrazione passati sull'head da rilasciare (CI Linux e Windows).
- [ ] Scenario reale completo passato: crea archivio, carica, interrompi, recupera su un'installazione nuova, scarica, confronta i byte.
- [ ] Restore indipendente passato e export indipendente verificato offline.
- [ ] Installazione pulita passata.
- [ ] Benchmark registrati con dataset e ambiente.
- [ ] Nessun difetto aperto che possa falsificare un commit o perdere dati confermati.
- [ ] Per distribuire a terzi: esito di #46, istruzioni sulle credenziali, trasparenza sull'uso di Telegram, privacy e notice del pacchetto (#28).

La presenza di questi documenti, da sola, non soddisfa la checklist.
