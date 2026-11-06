# Fixture

Conservare solo dati sintetici e senza credenziali.

- `tdlib/`: firme estratte dallo schema TDLib fissato, usate per confrontare le richieste serializzate.
- `protocol/v1/`: fixture byte-level del formato remoto v1 (GV-10). `valid/` contiene una history coerente: bootstrap, otto eventi concatenati dal genesis (uno per mutazione, più il riuso di un blob esistente) e un checkpoint in due parti dello stato risultante. `invalid/` contiene documenti negativi. `manifest.json` riporta SHA-256 dei positivi e codice d'errore atteso dei negativi.

Le fixture di protocollo sono congelate (`-text` in `.gitattributes`, nessuna conversione di fine riga). Si rigenerano solo come cambio di formato deliberato:

```bash
GRAMVAULT_REGENERATE_FIXTURES=1 cargo test -p gramvault-protocol --test v1_fixtures
```
