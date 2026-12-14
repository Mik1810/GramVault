# GramVault — registro delle dipendenze

GramVault è distribuito con licenza AGPL-3.0-or-later ([LICENSE](../LICENSE), decisione del 2 dicembre 2026 in [TELEGRAM_TERMS.md](TELEGRAM_TERMS.md#decisione-del-2-dicembre-2026)). Le licenze adottate finora (MIT, Apache-2.0, Zlib, BSL-1.0, public domain di SQLite) sono compatibili. gperf è solo uno strumento di build e non finisce nel pacchetto. Ogni nuova dipendenza deve avere una licenza compatibile con l'AGPL.

## Adozione #90 — cifratura degli archivi (C1)

- **age =0.13.0** (progetto rage), licenza MIT OR Apache-2.0, MSRV 1.87, con `default-features = false`: identità post-quantum `mlkem768x25519` e password `scrypt`, senza la feature `legacy` (chiavi solo X25519, deprecate). Usato nel crate `gramvault-protocol` (`crypto.rs`) per cifrare i documenti del protocollo v2 ([PROTOCOL_V2](PROTOCOL_V2.md)). Il crate si dichiara 0.x "beta, solo per test": per questo è fissato a una versione esatta, e le fixture cifrate in `tests/fixtures/protocol/v2` fermano un aggiornamento che cambiasse il formato.
- Prova: lo [spike C0](ENCRYPTION.md#10-spike-c0-6-dicembre-2026) su un file da 2,2 GB, e le fixture v2 decifrate anche con lo strumento esterno rage 0.13.0 (identici: nota, file a parti unito con `copy /b`, evento).
- Nel lockfile entrano 71 pacchetti. Primitive: age-core, ml-kem, module-lattice, kem, x-wing, hpke, curve25519-dalek, x25519-dalek, scrypt, salsa20, pbkdf2, sha3, keccak, turboshake, secrecy, zeroize_derive e i crate RustCrypto delle curve (p256, p384, p521, elliptic-curve e dipendenze), che hpke porta con sé ma GramVault non usa. age porta anche la localizzazione dei propri messaggi (fluent, i18n-embed, rust-embed, unic-langid). Licenze: MIT, Apache-2.0, BSD-3-Clause (curve25519-dalek, x25519-dalek, subtle), MIT OR Apache-2.0 OR BSD-1-Clause (fiat-crypto) e Apache-2.0 OR GPL-2.0-only (self_cell, adottato con Apache-2.0): tutte compatibili con l'AGPL-3.0. Gli avvisi dei pacchetti si generano da `cargo metadata`, quindi li includono da soli.
- Verifica: test del protocollo su Linux (WSL) e su Windows; il resto dell'app non usa ancora la cifratura (C2).

## Adozione #60 — segreti su Linux

Solo per il target Linux (`cfg(target_os = "linux")` in `crates/platform`): non entrano nella build Windows né negli avvisi dell'MSI, che `prepare-msi.mjs` filtra sulla piattaforma Windows.

- **secret-service =6.0.0**, licenza MIT OR Apache-2.0, MSRV 1.89.0, senza feature predefinite e con `rt-default` e `crypto-rust`. Parla con il portachiavi di sistema (Secret Service: GNOME Keyring, KWallet) su D-Bus tramite zbus, in Rust puro: non serve libdbus. Conserva una chiave casuale di 256 bit dell'utente. Le chiamate sincrone girano su un thread a parte, fuori dal runtime della sessione.
- **chacha20poly1305 =0.11.0** (RustCrypto), licenza Apache-2.0 OR MIT, MSRV 1.85. Cifra con XChaCha20-Poly1305, sotto quella chiave, il file della chiave del database TDLib e quello delle credenziali API: su disco resta solo testo cifrato, come con DPAPI su Windows.
- **Tauri =2.12.5 e rfd =0.18.0 anche per Linux**, nell'app desktop con la feature `desktop-ui`. Le stesse versioni di Windows. Tauri su Linux usa WebKitGTK 4.1 e GTK 3 di sistema. rfd usa il backend `xdg-portal`, con `wayland`: il selettore di file passa per l'XDG Desktop Portal su D-Bus (ashpd, zbus). Il backend GTK di rfd 0.18 avrebbe collegato `gtk-sys` 0.19 accanto al 0.18 di Tauri, e Cargo lo rifiuta.
- Le transitive (zbus e le sue dipendenze, aead, chacha20, poly1305) sono fissate in Cargo.lock. Verifica: clippy e test su Linux (WSL) e su Windows. La prova con un portachiavi reale è nella prova in WSLg della #60.

## Pacchetto MSI (#28)

- **WiX Toolset 3.14** (`wix314-binaries.zip` da `wixtoolset/wix3`): strumento di build che Tauri scarica al primo `npm run desktop:msi` e verifica con l'hash che conosce. Serve solo a costruire l'installer e non finisce nel pacchetto.
- Gli avvisi di terze parti del pacchetto sono generati da `scripts/prepare-msi.mjs`. Crate con licenza MPL-2.0 collegati all'app: cssparser, cssparser-macros, dtoa-short, option-ext, selectors. La MPL-2.0 è compatibile con l'AGPL-3.0 (Secondary License, §3.3). Cinque crate non includono un file di licenza (alloc-stdlib, selectors, webview2-com, webview2-com-macros, webview2-com-sys): negli avvisi c'è la licenza dichiarata nel manifest.

## Adozione GV-24 — prefisso internazionale nell'accesso

- libphonenumber-js 1.13.17 (versione esatta in `package.json`), licenza MIT. Dal sottoinsieme `libphonenumber-js/min` si usano solo l'elenco dei paesi e i prefissi internazionali, per il campo del numero nella schermata di accesso. Non valida né invia il numero: lo controlla Telegram. I nomi dei paesi in italiano vengono da `Intl.DisplayNames` del browser.
- country-flag-icons 1.6.20 (versione esatta), licenza MIT. Bandiere SVG incluse nel pacchetto, senza richieste di rete: Windows non disegna le bandiere come emoji.

## Adozione GV-24 — icone dei file per estensione

Le icone sono in `apps/desktop/frontend/file-icons/`: 93 SVG, circa 116 KB, incluse nell'app senza richieste di rete. Le genera `tools/make_file_icons.py` partendo dall'estensione installata e dalla copia di Material Icon Theme; lo script legge solo dati e non esegue codice delle estensioni. L'associazione estensione → icona, generata nello stesso passo, è in `frontend/fileIcons.ts` e copre 149 estensioni; le altre usano l'icona generica del file. Le cartelle mantengono l'icona attuale.

- **Atom Material Icons 2.0.1** (estensione per VS Code `atommaterial.a-file-icon-vscode`). Licenza MIT, «Copyright (c) 2023 Elior "Mallowigi" Boukhobza and Philipp "PKief" Kief». Le icone dei file e la loro associazione vengono dal suo tema (`dist/a-file-icon-vscode-icon-theme.json`). Nei file copiati l'intestazione della licenza è rimossa: la licenza è riportata qui.
- **Material Icon Theme**, icone di Python, Kotlin e PHP, prese dalla copia in `AtomMaterialUI/a-file-icon-vscode` all'etichetta v5.14.1. Licenza MIT, «Copyright (c) 2021 Philipp Kief».
- **Java**: la tazza di Atom Material Icons con i colori del logo di Java, vapore rosso e tazza blu. È una modifica consentita dalla licenza MIT. Il logo di Java è un marchio di Oracle e qui indica solo il tipo di file.

## Adozione GV-24 — selettori di file Windows

- rfd =0.18.0, senza feature predefinite, solo per il target Windows e solo con la feature `desktop-ui` dell'app desktop. Apre la finestra standard di Windows per scegliere file e cartelle da caricare e la cartella dei download. Licenza dichiarata MIT. Nel lockfile aggiunge soltanto rfd 0.18.0 e objc2-uniform-type-identifiers 0.3.2 (quest'ultima serve solo su macOS). Le altre dipendenze erano già risolte per Tauri. Verificata con la build locale Windows e il workflow Desktop prototype.

## Adozione GV-09 — intenzioni e outbox

Nessuna nuova libreria scaricata: il catalogo riutilizza serde 1.x già risolta e fissata in Cargo.lock per i payload locali tipizzati. Il JSON delle intenzioni è indipendente dai byte wire immutabili dell'evento. La migrazione schema 0004 conserva le revisioni precedenti; contratto e verifiche in OPERATIONS.md e validation/GV-09.md.

## Adozione GV-07 — catalogo SQLite

- rusqlite =0.41.1, feature `bundled`, `backup`, `functions` e default; MIT, MSRV dichiarata 1.89.0.
- libsqlite3-sys 0.39.1 nel lockfile, MIT, MSRV 1.88.0; amalgamation SQLite **3.54.1**, verificata nel sorgente scaricato `sqlite3.h`. La SQLite incorporata viene compilata in C, senza dipendere dalla SQLite di sistema. SQLite upstream è public domain; preservare i testi di licenza del wrapper nella futura distribuzione.
- fs2 =0.4.3, MIT/Apache-2.0, usata per lo spazio disco disponibile prima del backup. Non sostituisce il WriterLock OS esistente.
- Versioni/features risolte in Cargo.lock; verifica con Rust 1.99.1 in WSL e CI Windows. Non è un audit legale completo delle transitive. Vedere [GV-07](validation/GV-07.md).

## Adozione GV-05 — SHA-256 diagnostico

Lo spike CLI usa sha2 0.10.9, fissato esattamente nel workspace e nel lockfile, feature predefinita std, licenza dichiarata MIT OR Apache-2.0. Calcola SHA-256 in streaming sui byte sintetici e sui download; gli ID TDLib non sostituiscono l'hash. Dipendenze effettive aggiunte nel lockfile: digest 0.10.7, crypto-common 0.1.7, block-buffer 0.10.4, generic-array 0.14.7, typenum 1.20.1, cpufeatures 0.2.17 e version_check 0.9.5. Questo elenco registra l'adozione, non un audit legale completo delle dipendenze.

Baseline GV-00, 5 novembre 2026; [issue #1](https://github.com/Mik1810/GramVault/issues/1).

Stato aggiornato: toolchain, build nativa e workspace adottati e verificati nelle issue #2–#4. Le tabelle della baseline descrivono le scelte iniziali; versioni ed evidenze effettive sono registrate negli aggiornamenti in fondo e nei report collegati.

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

## Adozione verificata GV-01–GV-03 — 6 novembre 2026

- Rust/Cargo 1.99.1, target x86_64-pc-windows-msvc, Visual Studio Build Tools 2022 17.14.44, toolset 14.44.35207 e Windows SDK 10.0.26100.0. Revisioni TDLib/vcpkg nel [lock nativo](../native/tdlib.lock.json); checksum schema/DLL/runtime nel [manifest](../native/artifacts.windows-x64.json). La toolchain WSL è usata per sviluppo e test del core.
- TDLib 1.8.72 dal 14 dicembre (#94): revisione `13dc0eb1`, 526 commit dopo la 1.8.69. Le 38 firme usate (`tests/fixtures/tdlib`) sono identiche; `chat` e `supergroup` aggiungono solo campi. Stessa revisione vcpkg, stesse 15 DLL su Windows, stesse librerie di sistema e glibc 2.34 su Linux. [Run TDLib su dev](https://github.com/Mik1810/GramVault/actions/runs/49289107328): smoke con versione 1.8.72, adattatore e profilo cifrato riaperto. Prova reale sul canale di prova con la build di sviluppo: sessione della 1.8.69 riaperta senza nuovo accesso, caricamento confermato, download identico; la build con la 1.8.69 riapre poi la stessa cartella dati.
- [CI Windows nativa passata](https://github.com/Mik1810/GramVault/actions/runs/42128143368): versione TDLib 1.8.69, quattro simboli della nuova famiglia JSON, chiusura confermata; anche smoke adattatore passato. La verifica ABI originale è passata successivamente nella Sandbox locale, con Smart App Control ancora attivo sull'host.
- [Workspace Linux/Windows passato](https://github.com/Mik1810/GramVault/actions/runs/42128143327): lockfile root tracciato, fmt/clippy/test. Le dipendenze GUI e SQLite restano da adottare nelle rispettive issue, non sono funzionalità già implementate.

### Notice native raccolte dal build script

I testi dei sorgenti/port effettivi sono copiati in `.local/tdlib/licenses` e inclusi negli artefatti CI. Sono stati letti e confrontati con i seguenti identificativi; il controllo riguarda il bundle di sviluppo, non costituisce approvazione del futuro installer.

| Componente adottato | Ruolo | Testo licenza osservato | SHA-256 del notice raccolto |
| --- | --- | --- | --- |
| TDLib, commit 4c6377aa7386c39217878a9a56d581922ad37ca4 | DLL runtime | Boost Software License 1.0 | c9bff75738922193e67fa726fa225535870d2aa1059f91452c411736284ad566 |
| OpenSSL 3.6.1#3 | DLL runtime | Apache License 2.0 | 7d5450cb2d142651b8afa315b5f238efc805dad827d91ba367d8516bc9d49e7a |
| zlib 1.3.1 | DLL runtime | notice zlib, copyright Gailly/Adler | 845efc77857d485d91fb3e0b884aaa929368c717ae8186b66fe1ed2495753243 |
| gperf 3.3 | strumento di generazione durante la build | testo GNU GPL v3 | 8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903 |

gperf è uno strumento della build, non una DLL runtime del pacchetto. Il bundle locale raccoglie inoltre DLL del runtime MSVC dalla toolchain installata: il manifest ne registra nomi, size e hash. La scelta fra runtime app-local e redistributable Microsoft, i relativi termini e l'inclusione delle notice nel pacchetto finale restano gate espliciti di #28/#29, prima della distribuzione. Non è stato pubblicato un installer né dichiarato completato un audit legale delle dipendenze transitive.

## Adozione GV-06 — 6 novembre 2026

- unicode-normalization =0.1.25, default-features std: MIT OR Apache-2.0; tabelle Unicode 17.0.0 per NFC. La versione esatta è intenzionale per normalization_version=1, non un vincolo a usare sempre la latest.
- Unicode Character Database 17.0.0, case folding predefinito completo (`C` e `F`). La tabella Rust deriva da `CaseFolding.txt` con `tools/generate_case_folding.py`, che verifica lo SHA-256 della sorgente. La licenza Unicode V3 è accanto alla tabella e inclusa negli avvisi dei pacchetti. Una modifica alle tabelle richiede una migrazione degli indici di ricerca. [Sorgente Unicode](https://www.unicode.org/Public/17.0.0/ucd/CaseFolding.txt).
- tinyvec 1.13.3 nel Cargo.lock, transitiva di unicode-normalization: Zlib OR Apache-2.0 OR MIT, con feature alloc della dipendenza risolta. Versione/licenze lette nei manifest effettivamente scaricati in WSL.
- Lowercase: str::to_lowercase della toolchain Rust 1.99.1, char::UNICODE_VERSION=(17,0,0) verificata localmente; guardie compile time per entrambe le tabelle. Non si usa char::to_lowercase al posto della conversione contestuale della stringa.
- uuid e serde riusati dal workspace per gli ID di ruolo; nessun nuovo binding nativo o dipendenza TDLib.
- [Contratto dominio](DOMAIN.md), fixture tests/fixtures/domain/names-v1.json e [verifica GV-06](validation/GV-06.md). Un aggiornamento delle equivalenze richiede migrazione/versione esplicita, anche se Cargo accetta la nuova libreria/toolchain.
