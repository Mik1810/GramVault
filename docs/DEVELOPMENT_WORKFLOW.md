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

Per produrre gli EXE Windows da WSL usare scripts/build-windows-from-wsl.sh con le librerie MSVC/SDK già installate. Dalla #8, SQLite bundled richiede anche un compilatore C per target MSVC e i relativi header: le sole librerie di link non bastano. Il precedente cross-build senza C non prova questo percorso; fino alla configurazione di compilatore/header usare la CI Windows nativa per la build completa. I test Linux non sostituiscono quelli Windows. Una modifica Rust non richiede di ricompilare TDLib: il bundle deve corrispondere al pin e ai manifest verificati.

## CI e merge

1. Pubblicare il blocco su dev. I workflow core e native vengono eseguiti su push per i percorsi pertinenti.
2. Verificare risultati sull'esatto head dev: core Linux/Windows e smoke nativo quando richiesto dalle modifiche. Attendere gli stessi run/handle; nessuna ripartenza dovuta al solo timeout di lettura.
3. Aprire o aggiornare una PR dev → main. Le PR dirette a dev mantengono la verifica per eventuali contributi; la promozione verso main usa i controlli push già eseguiti sullo stesso head dev, evitando un secondo run identico della PR.
4. Con autorizzazione al merge, usare expected head e metodo merge. Se main è avanzato in modo incompatibile, prima integrare main in dev e validare il risultato.
5. Verificare la CI del merge su main. Fast-forward dev al nuovo main solo se dev non contiene nuovo lavoro. Non cancellare dev.

Il bundle TDLib compilato vive nella cache di GitHub Actions, una per branch: dev legge anche quella di main, main non legge quella di dev. GitHub elimina le cache non usate da 7 giorni, e senza cache lo smoke nativo ricompila TDLib da sorgente (circa 70 minuti invece di 3). Per evitarlo lo smoke nativo gira anche in automatico su main ogni lunedì e giovedì: ripristinare la cache conta come uso e la mantiene. GitHub disattiva i run programmati dopo 60 giorni senza attività nel repository; in quel caso va riattivato dalla scheda Actions.

Questa è la procedura di lavoro, non una branch protection amministrativa: non sono state modificate regole server o permessi dell'account. I workflow filtrano i percorsi: una modifica solo documentale può non avere run core/native. Le skill non generano autorizzazioni aggiuntive per operazioni esterne.

## Skill del repository

- `gramvault-wsl-dev`: routing WSL/Windows, cache e verifiche proporzionate.
- `gramvault-wait`: attese di CI/processi, checkpoint e intervento umano senza polling eccessivo.
- `gramvault-promote`: verifica dell'head, merge, chiusura delle issue e pulizia dei branch.

I tre SKILL.md sono sotto .agents/skills e richiamati da AGENTS.md. Sono procedure brevi, senza introdurre un nuovo framework di orchestrazione.
