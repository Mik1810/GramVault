# Sviluppo WSL e promozione dev → main

## Branch

`dev` è il branch persistente di sviluppo; `main` contiene i blocchi verificati. Non servono branch permanenti per ogni issue. Il 6 novembre 2026 i dieci branch precedenti sono stati integrati o verificati equivalenti e rimossi; dev è stato creato dall'ultimo main consolidato.

Il grafico network mostra anche la cronologia e indica un aggiornamento periodico. Per sapere quali branch esistono adesso usare `git ls-remote --heads origin`; per verificare il codice usare ancestry, diff e test. Cancellare un branch non elimina la cronologia dei commit.

## Ambiente

Usare Bash in Ubuntu WSL per Git, ricerche, Python e Rust. Dal terminale Windows basta un ingresso come `wsl -d Ubuntu -- bash scripts/check-dev.sh`; le operazioni effettive vengono eseguite in Linux. PowerShell serve ancora per Sandbox, DPAPI/ACL e gli script del runner Windows.

Il repository corrente resta sul disco Windows, accessibile da WSL via /mnt/c. Cambiare shell non trasferisce i file nel filesystem Linux; tale migrazione si valuta separatamente preservando dati locali e worktree. Non si promette un fattore di accelerazione senza misure.

## Verifiche locali

    bash scripts/check-dev.sh gramvault-protocol
    bash scripts/check-dev.sh

Il primo comando esegue fmt e lint/test del package indicato; il secondo controlla tutto il workspace e il verificatore dei bundle. Eseguirli quando appropriato, senza ripetere una suite passata dopo sole modifiche documentali. La toolchain è quella fissata in rust-toolchain.toml. I target Cargo stabili sono gestiti dagli script esistenti.

La suite del protocollo esegue una prova breve con mutazioni a seed fisso delle fixture sintetiche v1 e v2. La campagna locale stampa il seed e il numero di controlli, con 30 secondi di durata predefinita.

    bash scripts/dev-wsl.sh test --release --locked -p gramvault-protocol --test document_fuzz fixture_mutations_timed -- --ignored --nocapture

`GRAMVAULT_PROTOCOL_FUZZ_SECONDS` cambia la durata. Se un controllo fallisce, l'output riporta il seed e l'iterazione per riprodurre la sequenza di mutazioni.

Per produrre gli EXE Windows da WSL usare scripts/build-windows-from-wsl.sh con le librerie MSVC/SDK già installate. Dalla #8, SQLite bundled richiede anche un compilatore C per target MSVC e i relativi header: le sole librerie di link non bastano. Il precedente cross-build senza C non prova questo percorso; fino alla configurazione di compilatore/header usare la CI Windows nativa per la build completa. I test Linux non sostituiscono quelli Windows. Una modifica Rust non richiede di ricompilare TDLib: il bundle deve corrispondere al pin e ai manifest verificati.

## Workflow

| File | Nome | Quando | Cosa fa |
| --- | --- | --- | --- |
| `ci.yml` | CI | ogni push e PR, tranne le modifiche di sola documentazione; saltata quando il contenuto è già stato controllato (sotto) | fmt, clippy e test Rust su Linux e Windows con la cache di Cargo, type-check e build della finestra |
| `packages.yml` | Packages | PR verso `main`, a mano (Run workflow), richiamato dalla release | costruisce e verifica MSI, `.deb`, AppImage e Flatpak e li conserva come artefatti per 7 giorni |
| `release.yml` | Release | tag `v*.*.*` su `main` | controlla tag e versioni, richiama Packages con l'attestazione di provenienza, crea la release in bozza |
| `tdlib.yml` | TDLib | modifiche al pin, agli script nativi o al codice che parla con TDLib, anche sulle PR; lunedì e giovedì su `main`; a mano | compila la TDLib fissata nella cache, smoke nativo su Windows, issue quando esce una TDLib più recente |
| `site.yml` | Site | push su `main` in `site/`; una release pubblicata lo riavvia su `main` | pubblica la guida su GitHub Pages; dopo una release controlla che la pagina Download la elenchi |

Un pacchetto nuovo (macOS, per esempio) è un job in più in `packages.yml`, con il suo file aggiunto all'elenco di `release.yml`, come è stato per AppImage e Flatpak.

I colori e le descrizioni delle label stanno in `.github/labels.json`; dopo una modifica si applicano a mano con `GH_TOKEN=... python3 scripts/sync-labels.py` (il token di `gh auth token` basta).

## CI e merge

La CI non rifà controlli già fatti sullo stesso contenuto (#99). Il primo job, `Changes`, esegue `scripts/ci-already-checked.sh` e salta il resto quando il contenuto è quello della testa di `dev`, già controllata dal push su `dev`: una PR da `dev` di questo repository, se `dev` contiene già `main` (il merge di prova della PR ha allora lo stesso albero; con un commit su `main` che `dev` non ha, la PR controlla tutto); e un push su `main` il cui merge commit ha lo stesso albero della testa di `dev`. TDLib non salta mai: ogni suo run riempie la cache del proprio ramo o della PR, e Packages ne ha bisogno quando cambia il pin (la PR legge solo la cache di `main` e la sua), come i tag e la release leggono quella di `main`. PR da altri rami o fork, run programmati e run a mano girano sempre. Packages gira comunque sulla PR. I job Rust della CI usano la cache di Cargo (`Swatinem/rust-cache`), salvata solo dai push su `dev` e `main`.

1. Pubblicare il blocco su dev. CI gira a ogni push; TDLib quando cambiano pin, script nativi o codice che parla con TDLib.
2. Verificare risultati sull'esatto head dev: CI su Linux e Windows, e TDLib quando richiesto dalle modifiche. Attendere gli stessi run/handle; nessuna ripartenza dovuta al solo timeout di lettura.
3. Aprire o aggiornare una PR dev → main. La PR esegue anche Packages: MSI, `.deb`, AppImage e Flatpak devono costruirsi e superare la verifica prima del merge.
4. Con autorizzazione al merge, usare expected head e metodo merge. Se main è avanzato in modo incompatibile, prima integrare main in dev e validare il risultato.
5. Verificare i run del merge su main: con lo stesso albero di dev, la CI risulta saltata dopo `Changes`; TDLib gira se il merge tocca i suoi percorsi. Fast-forward dev al nuovo main solo se dev non contiene nuovo lavoro. Non cancellare dev.

Le TDLib compilate per Windows e Linux vivono nella cache di GitHub Actions, una per branch: dev e i tag leggono anche quella di main, main non legge quella di dev. Packages e Release la ripristinano soltanto e si fermano se manca. GitHub elimina le cache non usate da 7 giorni; una TDLib ricompilata dopo mesi, con un'immagine del runner diversa, potrebbe non avere gli stessi SHA-256 dei manifest in `native/` e andrebbe fissata di nuovo (compilata lo stesso giorno su `dev` e su `main`, la 1.8.69 Linux era identica). Per evitarlo il workflow TDLib gira in automatico su main ogni lunedì e giovedì: ripristinare la cache conta come uso e la mantiene. GitHub disattiva i run programmati dopo 60 giorni senza attività nel repository; in quel caso va riattivato dalla scheda Actions.

Questa è la procedura di lavoro, non una branch protection amministrativa: non sono state modificate regole server o permessi dell'account. I workflow filtrano i percorsi: una modifica solo documentale non avvia CI né TDLib. Le skill non generano autorizzazioni aggiuntive per operazioni esterne.

## Skill del repository

- `gramvault-wsl-dev`: routing WSL/Windows, cache e verifiche proporzionate.
- `gramvault-wait`: attese di CI/processi, checkpoint e intervento umano senza polling eccessivo.
- `gramvault-promote`: verifica dell'head, merge, chiusura delle issue e pulizia dei branch.

I tre SKILL.md sono sotto .agents/skills e richiamati da AGENTS.md. Sono procedure brevi, senza introdurre un nuovo framework di orchestrazione.
