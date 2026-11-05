# GramVault — registro delle dipendenze

Baseline GV-00, 5 novembre 2026; [issue #1](https://github.com/Mik1810/GramVault/issues/1).

Stato: selezioni architetturali e requisiti di verifica. Nessun Cargo.toml/Cargo.lock o binario TDLib è ancora presente: nessuna versione della tabella seguente è dichiarata installata, fissata o compatibile per il solo fatto di essere candidata.

## Regole di adozione

1. Bloccare toolchain e target prima del workspace. Cargo.lock sarà tracciato per l'applicazione.
2. Scegliere una versione compatibile alla milestone proprietaria, registrando versione/commit, feature, MSRV, licenza e prova concreta. latest non è un requisito né una pin riproducibile.
3. Mantenere allineate egui/eframe/egui_extras. Verificare SQLite realmente incorporata da rusqlite e le feature abilitate, non la SQLite eventualmente installata nel sistema.
4. TDLib: registrare sorgente/commit, schema td_api.tl, toolchain nativa, target, configurazione build, hash di tdjson.dll e runtime transitivi. La compatibilità della JSON API non elimina la necessità di verificare i metodi della build usata.
5. Nessun segreto/sessione/file utente in Git, fixture, CI o pacchetto. Login personale solo nei test reali opt-in.
6. Durante gli aggiornamenti rieseguire le prove della dipendenza e le fixture di formato/normalizzazione interessate. Non cambiare equivalenze Unicode sotto normalization_version=1.

## Dipendenze native e strumenti

| Componente | Uso | Stato/owner | Evidenza necessaria |
| --- | --- | --- | --- |
| Rust/rustup/Cargo | Build del core e della GUI; target x86_64-pc-windows-msvc | Da fissare in [GV-01 / #2](https://github.com/Mik1810/GramVault/issues/2) | rust-toolchain.toml, versioni esatte, build su Windows |
| Visual Studio Build Tools + Windows SDK | Compilazione/link MSVC | Da rilevare/configurare in #2 | Installazione/workload/SDK effettivi e smoke build; cl può essere disponibile soltanto nel developer shell |
| CMake, generator e dipendenze TDLib | Build della libreria nativa | Da selezionare attraverso [build generator TDLib](https://tdlib.github.io/td/build.html) in #2 | Comando ripetibile per la combinazione scelta, nessuna DLL non tracciabile |
| TDLib/tdjson | Client Telegram e file; API JSON C | Scelta architetturale; commit/versione da fissare in #2 | Simboli td_create_client_id/td_send/td_receive/td_execute, schema e checksum; prova lifecycle in #4–#6 |
| Git | Versionamento | Disponibile nel PATH osservato | Versione esatta da registrare con il setup; non usata come prova di build Rust |
| Windows Credential Manager/DPAPI | Segreti locali e protezione chiave DB TDLib | API/platform da validare in #3 e auth #5 | Recupero segreto, logout, user account corretto; nessuna promessa di cifrare catalogo/cache |

Rilevazione di sola lettura del 5 novembre 2026 con Get-Command: git presente; rustc, cargo, rustup, cmake, cl e ninja non individuati nel PATH di questa sessione. Assenza dal PATH non dimostra assenza dal PC. Nessuno strumento è stato installato in GV-00.

## Crate candidati e confini

Versione esatta e licenza dei crate restano da registrare nella fase che li adotta; la tabella non è un audit di licenze transitive.

| Candidato | Modulo/uso | Feature/decisione da verificare | Adozione prevista |
| --- | --- | --- | --- |
| tokio | app: task, canali, timer, semafori | Solo feature necessarie; nessun block_on nel frame UI | #3/#4 |
| serde + serde_json | protocol/telegram: modelli e wire | Campi/chiavi duplicati rifiutati nel protocollo; conservare byte evento originali | #4/#11 |
| rusqlite | catalog: transazioni e query | bundled e backup secondo build scelta; FTS5 solo se introdotto; foreign_keys/WAL su connessioni corrette | #8 |
| uuid | domain: ID distinti | Generazione casuale e rappresentazione canonica secondo contratto; tipi separati per ruolo | #7 |
| sha2 | protocol/transfers: SHA-256 | Streaming e hash sui byte; non usare identificatori TDLib al posto dell'hash | #11/#14 |
| unicode-normalization + lowercase scelto | domain: name_key | Registrare tabelle/versione Unicode di NFC e lowercase, anche se std | #7 |
| thiserror | domain/app: errori tipizzati | Codici stabili, nessun segreto nel Display | #3/#7 |
| tracing + subscriber | diagnostica | Redaction di credenziali e dati file; retention log limitata | #3 |
| egui + eframe + egui_extras | desktop: finestre e tabella | Versioni compatibili, spike su tastiera/DPI/accessibilità/virtualizzazione | #23/#24 |
| libloading o binding TDLib minimo | telegram: FFI | Scelta in #2/#4, firme della build; DLL da percorso esplicito, lifetime corretto | #2/#4 |
| libreria percorsi applicativi | platform: data/config/cache | Risoluzione Windows per utente, non cwd; nome da fissare nel workspace | #3 |
| libreria lock file / API Windows | platform: writer locale | Lock OS mantenuto con handle vivo, recupero dopo crash; non solo PID file | #3 |
| libreria credenziali / binding Windows | platform: storage segreti | Valutare DPAPI/Credential Manager e dipendenze; niente token nel config pubblico | #3/#5 |

Le librerie generiche senza nome sono decisioni esplicitamente rimandate allo spike; non aggiungere più soluzioni per la stessa funzione senza una motivazione misurabile. Nessun servizio OpenAI o altro provider AI è richiesto dall'architettura v1.

## Registro da compilare quando si adotta una dipendenza

Per ogni voce selezionata conservare in questo file o in un manifest collegato:

- Nome e ruolo, fonte ufficiale, versione/tag/commit esatto.
- Toolchain minima, target e feature abilitate; versione transitiva critica se rilevante.
- Licenza della revisione utilizzata e notice da distribuire; per librerie native anche runtime transitivi e relativi obblighi.
- Data, macchina e comando della verifica; esito e limiti/non eseguito.
- Per TDLib: hash DLL, schema/API, build flags e origine degli artefatti.
- Issue/PR proprietaria dell'aggiornamento; eventuale impatto su schema, protocollo, checkpoint e normalizzazione.

Non scegliere oggi numeri di versione sulla base di una pagina latest: questa issue registra il processo e i componenti, la #2 fissa quelli necessari allo spike e le milestone successive i crate effettivamente aggiunti.

## Fonti tecniche verificate

### Aggiornamento GV-01

Il setup successivo alla baseline ha fissato Rust 1.99.1 e le revisioni native nel [lock TDLib/vcpkg](../native/tdlib.lock.json), aggiunto il [workflow WSL/Windows](BUILD_WINDOWS.md) e lo smoke tool con Cargo.lock. Il [report GV-01](validation/GV-01.md) distingue tool installati, compilazioni già provate e verifica DLL ancora pendente. La tabella iniziale sopra descrive lo stato al momento di GV-00, non annulla le evidenze successive.

La compilazione native usa le licenze dei sorgenti/port effettivi e le copia nel bundle locale; gli obblighi del runtime Microsoft e la prova su macchina pulita restano da verificare prima della distribuzione. Nessun artefatto nativo è dichiarato funzionante finché lo smoke reale non passa.

- [TDLib JSON API](https://core.telegram.org/tdlib/docs/td__json__client_8h.html): API asincrona, correlazione @extra, ricevitore unico e chiusura. Implementazione da riallineare alla revisione fissata.
- [TDLib LICENSE_1_0.txt](https://github.com/tdlib/td/blob/master/LICENSE_1_0.txt): testo upstream da conservare/verificare sulla revisione scelta; non certifica da solo le dipendenze transitive.
- [rusqlite](https://docs.rs/rusqlite/latest/rusqlite/): wrapper SQLite e supporto backup; versioni/feature effettive da fissare.
- [egui](https://github.com/emilk/egui): progetto GUI, da validare con il prototipo desktop.

Queste consultazioni non sono una prova di installazione, una verifica legale o un test end-to-end. Le altre capacità e prove operative sono descritte nella [guida](IMPLEMENTATION_GUIDE.md).
