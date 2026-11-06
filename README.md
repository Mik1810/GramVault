# GramVault

Client desktop in Rust per organizzare file conservati in un canale Telegram privato, con un'interfaccia simile a un file explorer.

È iniziata l'implementazione della baseline M0: decisioni, registro dipendenze e contratto iniziale del protocollo. Non contiene ancora un'applicazione eseguibile.

## Documentazione

- [Piano architetturale e roadmap](PLAN.md): perimetro della prima release, stack, modello dati, strutture ottimizzate, consistenza, rischi e milestone.
- [Guida di implementazione passo per passo](docs/IMPLEMENTATION_GUIDE.md): 30 passi con moduli da creare, schema SQLite, protocollo remoto, algoritmi, gestione dei guasti e criteri di verifica.
- [ADR 0001: perimetro e limiti v1](docs/decisions/0001-v1-scope.md): decisioni adottate, default, versionamento e motivi di sola lettura.
- [Registro dipendenze](docs/DEPENDENCIES.md): componenti scelti/candidati e prove richieste prima di fissarne le versioni.
- [Specifica del protocollo v1](docs/PROTOCOL_V1.md): contratto remoto; schema wire congelato con parser e fixture in GV-10 ([verifica](docs/validation/GV-10.md)).
- [Verifica GV-00](docs/validation/GV-00.md): copertura dei requisiti e limiti della validazione documentale.
- [Sviluppo WSL e build Windows](docs/BUILD_WINDOWS.md): toolchain fissata, build TDLib e smoke test nativo.
- [ADR 0002: workflow WSL](docs/decisions/0002-wsl-development.md): sviluppo/test Linux e verifica del prodotto Windows MSVC.
- [Issue di implementazione](https://github.com/Mik1810/GramVault/issues): attività con dipendenze e criteri di completamento.
- [Workspace e diagnostica](docs/WORKSPACE.md): configurazione, percorsi per account/vault, lock OS e logging protetto.
- [Verifica GV-02](docs/validation/GV-02.md): test WSL/Windows eseguiti e limiti ancora aperti.

Leggere prima il piano, poi seguire la guida a partire da M0/M1. La prima versione proposta prevede Windows x64 e un solo PC che modifica l'archivio. Le cartelle sono virtuali e la navigazione usa un catalogo locale recuperabile dai metadati salvati su Telegram.

Le prestazioni indicate nei documenti sono obiettivi da misurare. Un canale privato non fornisce cifratura end-to-end; la cifratura applicativa non è inclusa nella proposta v1. Mantenere una copia indipendente dei file importanti.
