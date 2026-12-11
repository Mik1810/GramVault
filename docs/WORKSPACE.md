# Workspace e avvio locale

GV-02 / [issue #3](https://github.com/Mik1810/GramVault/issues/3). Il workspace introduce configurazione, isolamento dei percorsi, lock e logging; non implementa ancora catalogo SQLite, protocollo, login o GUI explorer.

## Confini

domain non dipende da SQL, TDLib o UI. protocol dipende da domain; catalog da domain/protocol; telegram da domain; platform gestisce percorsi, credenziali e lock OS. app orchestra questi confini e configura il runtime. cli/desktop dipendono da app/platform, senza accesso SQL diretto. I moduli funzionali ancora vuoti verranno realizzati nelle rispettive issue; la presenza del crate non dichiara una funzione completata.

Le dipendenze effettive sono nel Cargo.lock root. egui/eframe/egui_extras e rusqlite non vengono aggiunti prima delle rispettive milestone: compatibilità fra GUI crate, feature SQLite e versione incorporata saranno provate al momento dell'adozione. Il vecchio lock separato dello smoke tool viene sostituito dal lock del workspace.

## Configurazione

[config.example.json](../config.example.json) contiene soltanto impostazioni non sensibili. Campi omessi usano i default ADR; valori negativi, zero per budget, overflow nella somma, concurrency fuori 1–8, page size fuori 1–1000 e log level ignoto sono rifiutati. Il percorso dati, se fornito, deve essere assoluto. Config ed env file richiedono percorsi espliciti assoluti e sono letti con limite 64 KiB, senza mutare l'ambiente globale.

Le credenziali restano nel .env locale escluso da Git e sono lette dal modulo platform condiviso anche dallo smoke tool. Non vengono serializzate in AppConfig. Debug ed errori del loader non includono i valori. Il supporto DPAPI per i segreti di sessione/TDLib verrà aggiunto nel flusso autenticato; .env in chiaro è la scelta dell'utente per le credenziali API di sviluppo.

## Diagnostica WSL

```bash
bash scripts/dev-wsl.sh test --workspace
bash scripts/dev-wsl.sh clippy --workspace --all-targets -- -D warnings
bash scripts/dev-wsl.sh run -p gramvault-cli -- doctor
bash scripts/dev-wsl.sh run -p gramvault-cli -- --config /absolute/path/config.json doctor --env-file /absolute/path/.env
```

doctor verifica soltanto impostazioni e, se richiesto, credenziali locali. L'output dichiara logged_in=false; non viene simulata alcuna autorizzazione Telegram.

`fsck` e `stats` leggono il catalogo di un archivio in sola lettura, senza rete e anche con l'app aperta: [controllo locale e spazio](CATALOG_CHECK.md).

```bash
bash scripts/dev-wsl.sh run -p gramvault-cli -- --data-dir /absolute/path/data fsck --account-id 123 --vault-id 11111111-1111-4111-8111-111111111111
bash scripts/dev-wsl.sh run -p gramvault-cli -- --data-dir /absolute/path/data stats --account-id 123 --vault-id 11111111-1111-4111-8111-111111111111
```

## Percorsi e lock

Senza override, platform risolve la directory dati per utente attraverso directories::ProjectDirs, non attraverso il cwd. Ogni namespace è accounts/<account-id>/vaults/<uuid>; sotto di esso vengono predisposte config, catalog, tdlib, staging, cache, logs e backups. `cache` è solo la cartella di lavoro dei download: dall'11 dicembre 2026 GramVault non tiene copie dei file scaricati ([download](CACHE.md)). La cartella open-copies delle versioni precedenti viene cancellata all'apertura dell'archivio: dal 1 dicembre 2026 «Apri» usa la cartella dei download.

AppRuntime valida configurazione e scope, acquisisce writer.lock mediante File::try_lock e solo dopo crea le directory operative. L'handle resta posseduto dal runtime e non è sostituito da un PID file. Il file del lock rimane presente alla chiusura: il lock OS si libera con l'handle o dopo crash del processo.

```bash
bash scripts/dev-wsl.sh run -p gramvault-cli -- --data-dir /absolute/path/test-data lock-probe --account-id 123 --vault-id 11111111-1111-4111-8111-111111111111 --hold-ms 60000
```

Un secondo processo sullo stesso scope deve fallire; account/vault diversi hanno percorsi distinti. Il test di integrazione uccide il primo processo e dimostra che un terzo può riacquisire lo stesso lock senza cancellare writer.lock. Questa prova riguarda il meccanismo locale; la successiva apertura del DB deve mantenere il vincolo di acquisizione prima delle scritture. Nessun lock distribuito è garantito.

## Logging

Il formatter tracing invia record a stderr e applica una allowlist: event_code noto, request_id numerico, operation_id UUID canonico e success. Messaggi liberi, span, campi e valori non riconosciuti non vengono riversati nei log; telefono/codici/password/hash/caption/path sono oscurati anche se una dipendenza li passa come campi. La directory logs è predisposta; persistenza, retention e diagnostica avanzata saranno aggiunte prima della release senza introdurre crescita disco illimitata.

Il test auth_failed verifica valori sentinella nei campi, nel messaggio e nello span. Il test non implica che il login reale sia già disponibile. La GUI desktop resta un punto d'ingresso dichiaratamente non disponibile fino alla sua milestone, non un explorer fittizio.
