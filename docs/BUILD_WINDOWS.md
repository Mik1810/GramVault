# Sviluppo WSL e build nativa Windows

Il workflow segue [ADR 0002](decisions/0002-wsl-development.md). Il prodotto finale è Windows x64 MSVC, anche quando il codice viene sviluppato in Ubuntu WSL 2.

## Ambiente fissato

- Rust 1.99.1, components rustfmt/clippy e target x86_64-pc-windows-msvc: [rust-toolchain.toml](../rust-toolchain.toml).
- TDLib e vcpkg a commit esatti: [native/tdlib.lock.json](../native/tdlib.lock.json). La revisione vcpkg è quella indicata dal generatore ufficiale TDLib consultato durante il setup.
- Build nativa: Visual Studio Build Tools 2022, workload C++ con SDK Windows e CMake. La revisione realmente verificata viene registrata nel report GV-01, non dedotta dall'etichetta latest.
- Artefatti temporanei in .local, esclusi da Git; cache sorgenti nativi in USERPROFILE/.cache/gramvault-native, senza spazi e con percorso corto. I lockfile di Cargo sono invece tracciati.

## Sviluppare da Ubuntu WSL

Rust Linux deve essere gestito da rustup e avere installata la versione fissata. Lo script non usa silenziosamente /usr/bin/cargo se Ubuntu contiene una versione differente.

```bash
bash scripts/dev-wsl.sh --version
bash scripts/dev-wsl.sh fmt --manifest-path tools/tdlib-smoke/Cargo.toml -- --check
bash scripts/dev-wsl.sh check --locked --manifest-path tools/tdlib-smoke/Cargo.toml --target x86_64-pc-windows-msvc
bash scripts/dev-wsl.sh clippy --locked --manifest-path tools/tdlib-smoke/Cargo.toml --target x86_64-pc-windows-msvc -- -D warnings
```

Output in `~/.cache/gramvault/target-linux`, sul file system Linux (`GRAMVAULT_LINUX_TARGET` per cambiarlo). Il cargo check cross-target verifica il codice Windows ma non linka o esegue l'eseguibile. I test del dominio e del protocollo saranno eseguiti sul target host Linux dopo la creazione del workspace; lo smoke test DLL rifiuta di fingere un'esecuzione Windows se avviato su Linux.

## Preparare Rust su Windows

Da PowerShell nella root del repository, dopo aver installato i prerequisiti Microsoft:

```powershell
& .\scripts\Setup-Rust.ps1
. .\scripts\Use-DevEnvironment.ps1
rustc --version
cargo --version
```

Setup-Rust scarica l'installer dal dominio ufficiale Rust e confronta SHA-256 con il checksum pubblicato. Installa Rust in .local/cargo e .local/rustup senza modificare il PATH globale. Il developer environment viene importato soltanto nel processo PowerShell corrente, usando vswhere per individuare una installazione C++.

## Compilare TDLib

```powershell
& .\scripts\Build-TdLib.ps1 -Jobs 2
```

Il processo segue il flusso del [build generator ufficiale](https://tdlib.github.io/td/build.html): sorgenti TDLib, vcpkg fissato, bootstrap, gperf/openssl/zlib x64-windows, toolchain CMake vcpkg e configurazione Release MSVC x64. Non richiede bot, login o api_id per compilare.

Lo script non cancella ricorsivamente directory di build. Se cambia il lock nativo, utilizzare una directory di build coerente e riconfigurare soltanto dopo aver controllato i path/cache esistenti; non riutilizzare inconsapevolmente una cache CMake per un'altra revisione.

I port autotools di vcpkg richiedono un percorso cache fisicamente privo di spazi: vcpkg risolve i nomi brevi NTFS nel percorso lungo e quindi il solo alias TELEGR~1 non risolve il problema. Ninja può inoltre fallire su percorsi oltre 260 caratteri; in un processo desktop packaged, LOCALAPPDATA può essere rediretto a un path ancora più lungo. La cache predefinita è quindi USERPROFILE/.cache/gramvault-native, con radice di massimo 64 caratteri. Se il profilo contiene spazi o la radice è troppo lunga, specificare NativeSourceRoot esplicitamente. Il repository non viene rinominato o spostato.

Risultati previsti:

- .local/tdlib/bin: tdjson.dll, runtime vcpkg e CRT MSVC copiati accanto alla DLL.
- .local/tdlib/licenses: notice dei componenti nativi; gli obblighi di distribuzione MSVC/SDK vanno verificati prima di un pacchetto pubblico.
- native/artifacts.windows-x64.json: hash/size dei binari generati e SHA-256 dello schema td_api.tl. Questo file viene prodotto solo da una build completata, non contiene hash inventati.

Non aggiungere DLL, SDK, sessioni o file personali al repository. Il manifest identifica gli artefatti della macchina che li ha compilati: non promette riproducibilità bit-identica fra toolchain native differenti.

## Eseguire lo smoke test Windows

```powershell
& .\scripts\Test-TdLib.ps1
```

Compila il piccolo eseguibile Rust con lockfile e target MSVC, poi lo esegue con PATH ridotto alle directory di sistema. Il programma richiede un percorso DLL assoluto e usa LoadLibraryExW con directory DLL e default di sistema sicuri. Verifica i simboli td_create_client_id, td_send, td_receive e td_execute; legge la versione, crea un client e attende authorizationStateClosed dopo close. Non avvia login e non richiede credenziali.

Un risultato positivo produce JSON con status=ok, versione, symbols=4 e closed=true. Errori, timeout, DLL mancante o percorso relativo restituiscono exit code non-zero. Il test non scarica file Telegram e non dimostra la correttezza di trasferimenti, sessioni o protocollo applicativo.

L'esecuzione con PATH minimo dimostra l'assenza di dipendenze dai path di sviluppo; non sostituisce una futura prova su un'installazione Windows pulita per il pacchetto finale.

Il workflow [TDLib](../.github/workflows/tdlib.yml) ripete setup, build e smoke su un nuovo runner Windows 2022. Non riceve il .env del PC o credenziali Telegram; conserva solo DLL/eseguibile, notice e checksum degli artefatti nativi. Un run verde prova lo smoke su quel runner, mentre installer e flusso completo su Windows pulito restano verifiche della release.

Le build successive possono riusare la cache binaria vcpkg o un bundle TDLib per lo stesso lock/script di build. Prima di caricare un bundle, lo smoke verifica revisioni, dimensioni e SHA-256 di tutte le DLL del manifest; lo strumento Rust viene comunque ricompilato. La cache evita di ricompilare C++ per una modifica al solo CLI e non sostituisce la prova nativa di esecuzione.

Il job viene eseguito anche sulle modifiche pertinenti a main per popolare una cache del branch base, riutilizzabile dalle PR successive secondo le regole GitHub. Una build già avviata non viene cancellata per un normale aggiornamento della stessa PR: il controllo successivo può riusare il bundle verificato.

## Credenziali Telegram

Per la successiva fase di autenticazione serve api_id/api_hash ottenuto da [my.telegram.org secondo la procedura ufficiale](https://core.telegram.org/api/obtaining_api_id). Non è necessario per lo smoke test di questa fase. Non inserirlo in issue, PR, log, fixture o file tracciati; la successiva implementazione del credential store dovrà riceverlo localmente.

Per preferenza dell'utente, lo sviluppo locale usa un normale file .env nella root, escluso da Git. Copiare [.env.example](../.env.example) e valorizzare TELEGRAM_API_ID e TELEGRAM_API_HASH sul PC. Le credenziali in questo file sono in chiaro: non allegarlo a report, commit o backup condivisi. Il loader applicativo deve leggere solo i due campi previsti, validare senza stamparli e non dipendere implicitamente dalla directory corrente; verrà collegato prima dei test autenticati. L'esistenza del file non significa login completato.

Nessuna modifica alla execution policy di sistema è richiesta dalla configurazione tramite file. Il client deve evitare di includere valori delle credenziali nei log o negli errori di parsing.

Il tool iniziale permette di verificare la configurazione senza autenticarsi o mostrare valori:

```bash
bash scripts/dev-wsl.sh run --locked --manifest-path tools/tdlib-smoke/Cargo.toml -- --validate-env /percorso/assoluto/al/.env
```

Il codice di login e l'eventuale password 2FA vengono richiesti solo dal flusso di autorizzazione dell'applicazione. Non si inventano credenziali e non si considera superato lo spike autenticato usando soltanto un client non autenticato.

## Pacchetto MSI

Dalla cartella `apps/desktop`, con il bundle TDLib fissato in `.local/tdlib` (compilato con Build-TdLib.ps1 o ripristinato dalla CI):

```powershell
npm run desktop:msi
```

Il comando esegue due passi:
1. [scripts/prepare-msi.mjs](../scripts/prepare-msi.mjs) controlla le DLL di `.local/tdlib/bin` contro [native/artifacts.windows-x64.json](../native/artifacts.windows-x64.json) (nome, dimensione, SHA-256). Poi scrive `target/msi/THIRD_PARTY_NOTICES.txt` con i testi di licenza di: Infine compila in `target/cli` il [programma da terminale](CLI.md), senza gli strumenti da sviluppatore ([build-cli.mjs](../scripts/build-cli.mjs)): l'MSI lo installa accanto a `gramvault.exe` e `verify-msi.mjs` controlla che abbia solo i comandi documentati.
   - i crate Rust collegati all'app per Windows (`cargo metadata --locked`);
   - i pacchetti npm di produzione;
   - TDLib, OpenSSL e zlib;
   - il runtime Visual C++;
   - le icone dei file.

   Scrive anche `target/msi/LICENSE-installer.txt`: l'AGPL con un paragrafo per riga e nessuna riga vuota, per la pagina della licenza dell'installer. Tauri avvolge il file in un suo RTF e trasforma ogni a capo in un paragrafo spaziato. Con il LICENSE originale, che va a capo a mano e separa i paragrafi con righe vuote, ogni riga si spezzerebbe e gli spazi raddoppierebbero.
2. `tauri build` costruisce l'MSI con [tauri.msi.conf.json](../apps/desktop/tauri.msi.conf.json). Al primo uso Tauri scarica WiX Toolset 3.14 da GitHub e ne controlla l'hash.

Il risultato è `target/release/bundle/msi/GramVault_<versione>_x64_en-US.msi`. L'installer è tutto in inglese, come l'app: `wix.language` è `en-US` (#100). Installa per tutta la macchina in `Program Files\GramVault`, con i permessi di amministratore. La cartella contiene l'eseguibile, le 15 DLL accanto, `LICENSE.txt`, `THIRD_PARTY_NOTICES.txt` e i tre file del pacchetto di Esplora file (sotto). Il codice di aggiornamento WiX è fisso in `tauri.msi.conf.json`, perché le versioni successive sostituiscano quella installata. La disinstallazione non tocca la cartella dati dell'utente (archivio, catalogo, sessione, credenziali). Se WebView2 manca, l'installer lo scarica.

Controllo del contenuto, senza installare:

```powershell
node scripts/verify-msi.mjs target\release\bundle\msi\GramVault_1.4.0_x64_en-US.msi --secret-env .env
```

Il controllo estrae l'MSI in una cartella temporanea (`msiexec /a`) e accetta solo i file attesi, con le DLL identiche al manifest. Con `--secret-env` cerca anche l'api_hash di sviluppo in ogni byte del pacchetto e stampa soltanto se l'ha trovato. Il workflow Packages costruisce e controlla l'MSI con il bundle TDLib nella cache del workflow TDLib, su ogni PR verso `main` o lanciato a mano, poi lo conserva come artefatto `gramvault-windows-x64-msi`.

Le immagini delle pagine dell'installer sono in `apps/desktop/installer/`. `banner.bmp` (493×58) è l'intestazione delle pagine interne, `dialog.bmp` (493×312) l'immagine delle pagine di benvenuto e di fine. Le disegna [scripts/Make-InstallerArt.ps1](../scripts/Make-InstallerArt.ps1) partendo da `icon/gramvault-master.png`. Contengono solo il nome «GramVault», così non vanno tradotte. La fascia blu di `dialog.bmp` è disegnata senza antialiasing, così arriva piena fino ai bordi invece di sfumare in una cornice grigia (#100). Si rigenerano con `powershell -File scripts/Make-InstallerArt.ps1` quando cambia l'icona.

Il pacchetto non è firmato: all'apertura Windows mostra l'avviso di SmartScreen per editore sconosciuto.

### Il pacchetto di Esplora file

Per la voce GramVault nel riquadro di navigazione di Esplora file (#52) l'MSI porta anche due file:
- `GramVault-Explorer.msix`, un pacchetto MSIX sparso;
- `GramVault-Explorer.cer`, il certificato che lo firma.

Il pacchetto sparso non contiene programmi. Dà a `gramvault.exe`, installato dall'MSI nella stessa cartella, l'identità che serve a Esplora file. Il collegamento sta nel manifest incorporato nell'eseguibile ([apps/desktop/windows/app.manifest](../apps/desktop/windows/app.manifest), elemento `msix`), che `build.rs` passa a Tauri al posto del suo. Senza pacchetto installato, Windows ignora quell'elemento.

[scripts/build-explorer-package.ps1](../scripts/build-explorer-package.ps1) costruisce il pacchetto da [packaging/windows/explorer](../packaging/windows/explorer) con `makepri` e `makeappx` e lo firma con `signtool` dell'SDK di Windows, in `target/msi`. `prepare-msi.mjs` si ferma se il pacchetto manca. In locale, senza argomenti, lo firma un certificato usa e getta con lo stesso soggetto (`CN=GramVault`), tolto dall'archivio dei certificati alla fine: va bene solo per provare su questo PC.

**Firma.** GramVault non paga un certificato di firma del codice (#70). Il pacchetto è firmato con un certificato autoprodotto del progetto, valido 10 anni, che il maintainer crea una volta con [scripts/new-explorer-certificate.ps1](../scripts/new-explorer-certificate.ps1). Il `.pfx` (chiave privata) non va nel repository. Va nei secret di GitHub `EXPLORER_CERT_PFX` (in base64) ed `EXPLORER_CERT_PASSWORD`. Il workflow Packages lo usa per firmare. Senza secret (per esempio da un fork) firma con un certificato usa e getta, e una release si ferma. `verify-msi.mjs` controlla che il pacchetto sia firmato proprio dal `.cer` che l'MSI porta accanto.

**Attivazione da parte dell'utente.** Nelle Impostazioni → Avanzate, sotto «Show in File Explorer», l'interruttore «Show in the navigation pane» (solo su Windows, e solo quando il pacchetto è accanto all'eseguibile) fa due cose ([apps/desktop/src/explorer/pane.rs](../apps/desktop/src/explorer/pane.rs)):
1. mette il certificato tra le Persone attendibili del computer (`LocalMachine\TrustedPeople`) con `certutil`, lanciato come amministratore: Windows mostra una sola richiesta UAC. Windows si fida così dei pacchetti firmati da quel certificato preciso: non è un'autorità di certificazione e non rende attendibile nient'altro;
2. installa il pacchetto per l'utente con `PackageManager.AddPackageByUriAsync` e la cartella dell'eseguibile come posizione esterna.

La voce compare dal successivo avvio di GramVault, perché l'identità vale dall'avvio. Spegnere l'interruttore toglie il certificato, con un'altra richiesta UAC, e il pacchetto: subito se GramVault gira senza la sua identità, altrimenti appena GramVault si chiude, con un processo nascosto che aspetta la chiusura (Windows chiude tutti i processi di un pacchetto che toglie). Con il pacchetto, l'icona della barra delle applicazioni è il logo del pacchetto. Le sue varianti (dimensioni esatte e versioni «senza piastra», disegnate da [scripts/Make-ExplorerIcons.ps1](../scripts/Make-ExplorerIcons.ps1)) e il loro indice `resources.pri`, fatto con `makepri`, stanno anche accanto all'eseguibile, nella cartella `Assets`: Windows li cerca nella posizione esterna. Senza la variante «senza piastra» Windows disegna il logo su una piastra del colore d'accento. Le cartelle degli archivi in `%USERPROFILE%\GramVault` funzionano anche senza.

**Disinstallazione.** [apps/desktop/installer/uninstall-cleanup.wxs](../apps/desktop/installer/uninstall-cleanup.wxs), collegato da `fragmentPaths` e `componentGroupRefs` in `tauri.msi.conf.json`, aggiunge due azioni prima di `RemoveFiles`, solo alla disinstallazione completa: `gramvault.exe --uninstall-cleanup` come l'utente (cartelle registrate e pacchetto) e, come amministratore, un comando di Windows PowerShell che toglie dalle Persone attendibili il solo certificato di `GramVault-Explorer.cer`, trovato per impronta. Per il certificato non si usa `gramvault.exe`: lanciato dall'account di sistema non partiva (errore 1721), con il manifest che punta al pacchetto in rimozione. Un errore non blocca la disinstallazione.

### Il pacchetto per il Microsoft Store

GramVault va sul Microsoft Store come MSIX completo (#70), con il nome «GramVault» (Store ID `9N2B5MHZ2V0S`, `https://apps.microsoft.com/detail/9N2B5MHZ2V0S`). Il nome, bloccato da una prenotazione fallita, è stato liberato da Microsoft il 21 dicembre; il prodotto provvisorio «GramVault for Desktop» (`9NC03WTJRTQM`) non è mai stato inviato. Lo Store firma il pacchetto dopo la certificazione: non serve un certificato del progetto, e chi installa dallo Store non vede l'avviso di SmartScreen. L'MSI su GitHub resta com'è.

- **Manifest:** [packaging/windows/store/AppxManifest.xml](../packaging/windows/store/AppxManifest.xml), con l'identità che il Partner Center ha assegnato al prodotto (`GramVault.GramVault`, editore `CN=E30199EF-F88B-491F-94C7-ED1D57F0BA26`), solo `runFullTrust`, l'estensione `windows.cloudFiles` e l'alias di esecuzione `gramvault.exe`. La virtualizzazione del file system resta attiva: `unvirtualizedResources` per lo Store è riservata. Le cartelle che esistevano già prima dell'installazione, come i dati di un MSI in `%LOCALAPPDATA%\GramVault` e `%LOCALAPPDATA%\io.gramvault.desktop`, si leggono e si scrivono dove sono; quelle nuove finiscono nella cartella del pacchetto.
- **Costruzione:** [scripts/build-store-package.ps1](../scripts/build-store-package.ps1), dopo `npm run desktop:msi`, mette in `target/store/gramvault-<versione>-x64.msix` l'eseguibile di `target/release`, le DLL di TDLib elencate in `tauri.msi.conf.json`, LICENSE, gli avvisi di terze parti e le icone del pacchetto di Esplora file. Il workflow Packages lo costruisce nel job dell'MSI e lo conserva come artefatto `store-windows-x64-msix`, che non va nella release: si carica a mano sul Partner Center.
- **Prova locale:** con `-Sign` lo script firma il pacchetto con un certificato usa e getta intestato all'editore dello Store e lascia il suo `.cer` accanto. Si mette il `.cer` tra le Persone attendibili del computer (una richiesta UAC), si installa con `Add-AppxPackage` e si avvia dal menu Start. Alla fine si toglie il pacchetto e il certificato.
- **Nell'app:** `store_install` dice se GramVault gira dal pacchetto dello Store (un'identità diversa da `GramVault.FileExplorer`). In quel caso la finestra nasconde l'interruttore «Show in the navigation pane», perché la voce nel riquadro di Esplora file viene già dal pacchetto, e il controllo delle nuove versioni (#82), perché gli aggiornamenti li fa lo Store. Solo lì, nel Benvenuto della configurazione, sotto i tre riquadri, c'è il link all'archivio dimostrativo: chi certifica l'app per lo Store, e chi vuole solo guardare, la vede senza un account Telegram.
- **Chiusura:** i segnali `Local\GramVault-*` di una copia impacchettata stanno nello spazio dei nomi del pacchetto, quindi un `gramvault.exe --quit` lanciato da fuori, come quello di una build di sviluppo, non la raggiunge. Per questo il manifest dichiara l'alias di esecuzione `gramvault.exe`: Windows lo mette in `%LOCALAPPDATA%\Microsoft\WindowsApps`, che è nel PATH, e `gramvault --quit` parte dentro il pacchetto e chiude la copia aperta. L'MSI non mette `gramvault.exe` nel PATH, quindi i due non si scontrano. L'eseguibile dentro `WindowsApps` non si avvia da fuori per percorso, e nemmeno con `Invoke-CommandInDesktopPackage`: Windows lo rifiuta mostrando un errore. Anche «Quit GramVault» nell'area di notifica chiude la copia dello Store.

## Pubblicazione

Si pubblicano l'MSI per Windows e, dal 4 dicembre 2026, il `.deb` e poi l'AppImage per Linux ([BUILD_LINUX](BUILD_LINUX.md#pubblicazione)); mai l'eseguibile da solo, che non parte senza TDLib accanto. Il workflow [release.yml](../.github/workflows/release.yml) parte da un tag di versione su `main`:

```bash
git tag -a v0.2.0 origin/main -m "GramVault 0.2.0"
git push origin refs/tags/v0.2.0
```

Il workflow fa questi passi, e si ferma al primo che fallisce:
1. Controlla che il tag sia su `main` e che la versione coincida con `Cargo.toml` (`workspace.package`), `apps/desktop/tauri.conf.json` e `apps/desktop/package.json`.
2. Richiama [Packages](../.github/workflows/packages.yml), che costruisce in parallelo MSI, `.deb` e AppImage con le TDLib fissate della cache del workflow TDLib (se mancano si ferma: non le ricompila), poi il Flatpak dal `.deb`, li controlla con `verify-msi.mjs`, `verify-deb.mjs`, `verify-appimage.mjs` e `verify-flatpak.mjs` senza eccezioni e ne registra l'attestazione di provenienza.
3. Firma MSI e AppImage per gli aggiornamenti dall'app e scrive `latest.json` (job *Update signatures*, vedi sotto).
4. Crea la release **in bozza** con MSI, `.deb`, AppImage, Flatpak, `latest.json` (con le firme degli aggiornamenti) e le note: cosa è cambiato, presa dalla sezione della versione in [CHANGELOG.md](../CHANGELOG.md) (senza quella sezione si ferma), poi installazione su Windows e su Linux, avviso SmartScreen, comandi di verifica). Lo SHA-256 dei file lo mostra GitHub accanto a ciascuno, quindi non serve un file di checksum.

La bozza non è visibile al pubblico: si controlla e si pubblica dalla pagina Releases. Chi scarica può verificare l'origine dei pacchetti con `gh attestation verify gramvault-<versione>-x64.msi -R Mik1810/GramVault` e lo stesso comando con il `.deb`, l'AppImage o il Flatpak. Per una nuova versione si aggiornano prima i tre numeri di versione e la sezione del CHANGELOG (breve: Added, Changed, Fixed), con un commit su `dev` portato in `main`.

### Aggiornamenti dall'app

Dalla 1.5 (#82) l'MSI e l'AppImage si aggiornano dall'app: l'avviso «È uscita GramVault X.Y.Z» scarica la nuova versione, GramVault ne controlla le firme e la installa quando l'utente sceglie «Riavvia e aggiorna», senza trasferimenti in corso. Il `.deb`, il Flatpak e le build di sviluppo aprono la pagina Download; la copia del Microsoft Store non mostra niente, perché la aggiorna lo Store.

- **Firme ibride.** Ogni pacchetto ha due firme Minisign: SLH-DSA-SHA2-128s, post-quantum e basata solo su funzioni di hash, ed Ed25519. Il pacchetto si installa solo se valgono entrambe e se tutte e due nominano la versione annunciata, così una versione vecchia non passa per una nuova. L'aggiornatore di Tauri (`tauri-plugin-updater`) controlla la SLH-DSA durante il download e prima di installare, [crates/update-signature](../crates/update-signature/src/lib.rs) le controlla entrambe dopo il download ([apps/desktop/src/updater.rs](../apps/desktop/src/updater.rs)). Scelta del 21 dicembre 2026, dopo che Anthropic e OpenAI hanno segnalato debolezze, non ancora descritte, nella matematica di alcune firme a curve ellittiche: basta che uno dei due algoritmi regga.
- **Chiavi.** Le chiavi pubbliche sono in [packaging/update/public-keys.json](../packaging/update/public-keys.json), dentro l'app al momento della compilazione; quella SLH-DSA anche in `plugins.updater.pubkey` di `tauri.conf.json`, e un test controlla che coincidano. Le chiavi segrete stanno in un solo file, ciascuna cifrata da Minisign con la stessa password (scrypt), fuori dal repository, con una copia di riserva del file e della password. Su GitHub sono i segreti `GRAMVAULT_UPDATE_KEYS` (il contenuto del file) e `GRAMVAULT_UPDATE_KEYS_PASSWORD`, letti solo dal job *Update signatures* di `release.yml`, mai dalle build delle PR.
- **Strumento.** [tools/update-keys](../tools/update-keys/src/main.rs): `generate --out <file>` crea il file delle chiavi (chiede la password due volte, almeno 12 caratteri; non sovrascrive), `public --keys <file>` mostra le chiavi pubbliche senza password, `sign --keys <file> --version <v> <pacchetti>` scrive accanto a ciascuno `.sig` (SLH-DSA, letta da Tauri) e `.ed25519.sig` e rifiuta un file di chiavi diverso da quello di `public-keys.json`, `manifest` scrive `latest.json`. La password viene da `GRAMVAULT_UPDATE_KEYS_PASSWORD` se impostata, altrimenti si chiede.
- **Release.** Il job *Update signatures* firma `gramvault-<v>-x64.msi` e `gramvault-<v>-x86_64.AppImage` e scrive `latest.json`, con indirizzo e firme di ciascuno (`windows-x86_64-msi`, `linux-x86_64-appimage`); la bozza allega solo `latest.json`. I file `.sig` scritti da `sign` servono a `manifest` e restano nel job: le stesse firme sono in `latest.json`, ed è lì che GramVault le legge. GramVault legge `https://github.com/Mik1810/GramVault/releases/latest/download/latest.json`, fisso in `tauri.conf.json`: niente arriva agli utenti finché la release resta in bozza o è una pre-release.
- **Installazione.** Su Windows GramVault chiude archivio, TDLib e cartelle di Esplora file come all'uscita, poi Windows Installer installa in modalità passiva (una richiesta UAC e una barra, nessuna domanda) e riavvia GramVault. Se l'UAC viene rifiutata l'installazione non avviene e GramVault va riaperto a mano. Su Linux l'AppImage viene sostituita e GramVault la avvia di nuovo da sé, non con il riavvio di Tauri: con l'ambiente della sessione senza i percorsi della vecchia immagine (quelli che il suo AppRun aveva aggiunto), dalla cartella di partenza (`OWD`), in un gruppo di processi suo e senza i file aperti ereditati. Altrimenti la nuova copia riceverebbe percorsi e descrittori della vecchia immagine, che resterebbe montata finché GramVault resta aperto.
- **Chiave persa o da cambiare.** Con le chiavi perse le copie installate rifiutano ogni aggiornamento firmato con chiavi nuove: si creano chiavi nuove, si aggiorna `public-keys.json` e chi usa GramVault scarica a mano, una volta, la versione che le contiene. Per cambiarle senza questo passaggio, l'ultima versione firmata con le chiavi vecchie deve già contenere quelle nuove. Una chiave segreta finita in mani altrui da sola non basta a firmare un aggiornamento, ma va cambiata lo stesso.

## Esecuzione locale e scelta attuale

L'utente ha scelto di proseguire con sviluppo/test in WSL e verifica nativa Windows CI, mantenendo Smart App Control attivo. Windows Sandbox resta un'opzione futura, non un prerequisito dello sviluppo e non è stato attivato. Una configurazione locale di prova `.local/GramVault-native-smoke.wsb` è disponibile sul PC: rete e clipboard disabilitate, solo bundle binario condiviso in lettura, nessun `.env`. Prima di usarla, verificare nuovamente i percorsi e concordare l'attivazione del componente Windows e l'eventuale riavvio. Per distribuire il client sul sistema principale mantenendo Smart App Control, valutare separatamente una firma riconosciuta.
