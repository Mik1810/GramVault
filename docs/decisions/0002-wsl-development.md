# ADR 0002 — sviluppo in WSL e compilazione Windows

Data: 5 novembre 2026. Stato: adottato su indicazione dell'utente durante GV-01.

## Decisione

Usare Ubuntu WSL 2 per scrivere codice, eseguire test del core, formatter, lint e controlli di compilazione. Il prodotto resta un'applicazione Windows x64: DLL TDLib, integrazione Windows, GUI e pacchetto finale devono essere compilati e provati su Windows MSVC.

Questa scelta cambia il workflow di sviluppo, non il perimetro del prodotto stabilito nell'[ADR 0001](0001-v1-scope.md). Rust è fissato in rust-toolchain.toml per entrambi gli ambienti. Un cargo check cross-target in WSL non prova linking o esecuzione su Windows.

## Separazione degli ambienti

- Sorgenti condivisi nel repository; output WSL sul file system Linux, in `~/.cache/gramvault/target-linux` (scrivere su `/mnt/c` è molto più lento; dal 3 dicembre 2026, #60), e Windows in .local/target-windows.
- WSL usa la propria installazione Rust/Linux; gli strumenti Windows locali al progetto restano in .local/cargo e .local/rustup. Non condividere la directory dei toolchain fra i due sistemi.
- Nei componenti domain/protocol/catalog mantenere i test indipendenti da Windows. platform e telegram hanno confini espliciti e prove native dove necessarie.
- Non sostituire il target MSVC con Windows GNU per far passare un controllo più facile. Cross-compilazione completa futura va dimostrata con toolchain, SDK, linking e test reali.
- Le cache e le sessioni runtime dell'applicazione restano separate da sorgenti e build; nessuna sessione Telegram o credenziale viene copiata in fixture o Git.

## Comandi

Da WSL usare scripts/dev-wsl.sh seguito dal comando cargo, ad esempio `bash scripts/dev-wsl.sh check --manifest-path tools/tdlib-smoke/Cargo.toml --target x86_64-pc-windows-msvc`. Il controllo cross-target non necessita del linker MSVC; l'eseguibile si produce invece con gli script PowerShell nativi dopo l'installazione di Build Tools e SDK.

L'installazione Microsoft già avviata rimane necessaria alla verifica nativa locale. Se l'ambiente Windows non è disponibile, i test WSL possono avanzare ma GV-01 non è dichiarata completata senza lo smoke test reale della DLL.
