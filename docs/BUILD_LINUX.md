# Build per Linux: .deb, AppImage e Flatpak

GramVault per Linux (#60) è la stessa app Tauri su WebKitGTK, solo x86_64. Il `.deb` è per Ubuntu 22.04 e Debian 12 o successive, e derivate; l'AppImage per le altre distribuzioni con glibc 2.35 o successiva; il Flatpak per qualsiasi distribuzione con Flatpak. I pacchetti li produce la CI; le build locali servono solo per provare. L'eseguibile si chiama `gramvault` (`mainBinaryName` in [tauri.conf.json](../apps/desktop/tauri.conf.json)); il crate resta `gramvault-desktop`.

## Cosa cambia rispetto a Windows

- **TDLib**: `libtdjson.so`, caricata con `dlopen` da un percorso assoluto, accanto all'eseguibile o in `/usr/lib/gramvault` ([ffi.rs](../crates/telegram/src/ffi.rs), [live.rs](../apps/desktop/src/live.rs)). OpenSSL e zlib sono librerie di sistema, da cui il pacchetto dipende.
- **Segreti**: al posto di DPAPI una chiave casuale nel portachiavi di sistema (Secret Service: GNOME Keyring, KWallet) sigilla con XChaCha20-Poly1305 la chiave del database e le credenziali API ([secrets.rs](../crates/platform/src/secrets.rs)). Senza portachiavi predefinito l'app lo crea; senza Secret Service non salva nulla e lo dice.
- **Selettori di file**: XDG Desktop Portal (rfd con `xdg-portal`).
- **Cartella dati**: `~/.local/share/gramvault`. Download in quella indicata da xdg-user-dirs, altrimenti `~/Downloads`.
- **Rete**: al posto di `GetNetworkConnectivityHint` la connettività di NetworkManager (D-Bus di sistema, proprietà `Connectivity`), letta una volta al secondo da un thread a parte ([network.rs](../crates/platform/src/network.rs)); come su Windows, a TDLib si inoltrano solo i cambi. Senza il controllo di connettività di NetworkManager (`ConnectivityCheckEnabled` falso, come in WSL) "limitata" e "portale" sono stime e non contano come rete assente; senza NetworkManager l'app lascia fare a TDLib.
- **WSL**: l'app imposta da sola `WEBKIT_DISABLE_DMABUF_RENDERER=1` quando trova `WSL_DISTRO_NAME`, perché in WSLg il renderer DMA-BUF di WebKitGTK lascia la finestra vuota.
- **VirtualBox e VMware con il 3D**: con la scheda simulata (`vmwgfx`) l'app imposta da sola `WEBKIT_SKIA_ENABLE_CPU_RENDERING=1` ([graphics.rs](../apps/desktop/src/graphics.rs)), perché WebKitGTK perde le icone e lascia riquadri neri. Vale la scelta dell'utente, se la variabile c'è già.

## Build locale in WSL

Pacchetti di sistema, una volta (`sudo`):

```bash
sudo apt-get install -y build-essential cmake gperf zlib1g-dev libssl-dev \
  libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev patchelf gnome-keyring
```

1. **TDLib**: `bash scripts/build-tdlib-linux.sh` compila la revisione di [native/tdlib.lock.json](../native/tdlib.lock.json) in circa 20 minuti con 3 job (ne servono circa 4 GB di memoria ciascuno). L'albero di build sta in `~/.cache/gramvault/tdlib-linux-build`, fuori da `/mnt/c`; il risultato in `.local/tdlib-linux` con licenze e manifesto.
2. **App**: la finestra si costruisce su Windows (`npm run build` in `apps/desktop`): i `node_modules` condivisi contengono binari Windows. Poi in WSL `bash scripts/dev-wsl.sh build --release -p gramvault-desktop --features desktop-ui,custom-protocol`, con l'output in `~/.cache/gramvault/target-linux`. Per avviarla, copiare `libtdjson.so` accanto all'eseguibile.
3. **Pacchetto di prova**: con la CLI di Tauri per Linux (la stessa versione di `package.json`, installata a parte), `GRAMVAULT_UNPINNED=1` e `beforeBuildCommand` vuoto. Poi `bash scripts/finalize-deb.sh <deb di Tauri>` e `node scripts/verify-deb.mjs target/deb/gramvault-<versione>-amd64.deb --unpinned`. Una build locale su un Ubuntu più recente richiede una glibc più nuova di quella ammessa: solo `--unpinned` la accetta.

## Il pacchetto

[tauri.deb.conf.json](../apps/desktop/tauri.deb.conf.json) e tre script:

1. [prepare-deb.mjs](../scripts/prepare-deb.mjs) controlla `libtdjson.so` contro [native/artifacts.linux-x64.json](../native/artifacts.linux-x64.json) e la glibc che richiede (al massimo 2.35, quella di Ubuntu 22.04), e scrive `target/deb/THIRD_PARTY_NOTICES.txt` con i crate Linux. Gli avvisi sono generati da [third-party-notices.mjs](../scripts/third-party-notices.mjs), lo stesso modulo dell'MSI. Infine compila il [programma da terminale](CLI.md), senza gli strumenti da sviluppatore, in `target/cli` ([build-cli.mjs](../scripts/build-cli.mjs)).
2. `tauri build --bundles deb`. Contenuto: `/usr/bin/gramvault`, `/usr/bin/gramvault-cli`, `/usr/lib/gramvault/libtdjson.so`, licenza e avvisi in `/usr/share/doc/gramvault`, icone e voce nel menu. Dipendenze: `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `libssl3 | libssl3t64` (Ubuntu 24.04 e successive hanno la seconda), `zlib1g`, `xdg-desktop-portal`; consigliati un portachiavi e un backend del portale.
3. [finalize-deb.sh](../scripts/finalize-deb.sh) chiama il pacchetto `gramvault` (Tauri lo chiamerebbe `gram-vault`, senza un'opzione per cambiarlo), elenca ogni dipendenza una volta e rende 0644 i file di dati.
4. [verify-deb.mjs](../scripts/verify-deb.mjs) controlla campi di controllo, l'elenco chiuso di 11 file con permessi e proprietario, la libreria fissata, la glibc, il programma da terminale (versione, comandi e nessuno strumento da sviluppatore, [verify-cli.mjs](../scripts/verify-cli.mjs)) e, con `--secret-env`, l'assenza dell'api_hash di sviluppo.

## L'AppImage

`npm run desktop:appimage` in `apps/desktop`, con [tauri.appimage.conf.json](../apps/desktop/tauri.appimage.conf.json). Tauri usa linuxdeploy, che scarica da sé insieme al suo plugin GTK e al runtime dell'AppImage, e copia nell'immagine le librerie di sistema di cui l'app ha bisogno (circa 150, tra cui WebKitGTK e GTK): l'AppImage pesa circa 160 MB, di cui una cinquantina per i componenti multimediali. Il runtime è statico e monta l'immagine con `fusermount3`, senza `libfuse2`.

**Video e musica:** [build-appimage.mjs](../scripts/build-appimage.mjs) dà al plugin GStreamer di linuxdeploy solo i componenti elencati in [appimage-media.mjs](../scripts/appimage-media.mjs), che vanno installati sul sistema di build, e lascia fuori `libpulse`: con quella di Ubuntu 22.04 l'orologio dell'audio a volte non ripartiva dopo un salto e il video restava fermo ([prova](validation/STREAMING.md)). Il client PulseAudio è quindi quello del sistema. L'indice dei componenti sta in `~/.cache/gramvault`, separato da quello degli altri programmi ([main.rs](../apps/desktop/src/main.rs)). `libavcodec` di Ubuntu è compilata con le parti GPL.

1. [prepare-appimage.mjs](../scripts/prepare-appimage.mjs) fa gli stessi controlli di `prepare-deb.mjs` (modulo comune [linux-tdlib.mjs](../scripts/linux-tdlib.mjs)), scrive `target/appimage/THIRD_PARTY_NOTICES.txt` e compila il programma da terminale come per il `.deb`.
2. Gli avvisi delle librerie di sistema si conoscono solo a build finita: con `--appdir auto` lo script legge la cartella `GramVault.AppDir` prodotta da Tauri, assegna ogni file ELF al suo pacchetto dpkg e aggiunge per ciascun pacchetto versione, file, sorgente e testo di `/usr/share/doc/<pacchetto>/copyright`, più la licenza MIT del runtime (AppRun). Un file senza pacchetto ferma la build. `build-appimage.mjs` mette poi gli avvisi completi in quella cartella e la impacchetta di nuovo con lo stesso strumento di linuxdeploy (`linuxdeploy-plugin-appimage`, scaricato da Tauri), senza ricompilare l'app. Se lo strumento manca, costruisce tutto una seconda volta.
3. [finalize-appimage.sh](../scripts/finalize-appimage.sh) la copia come `gramvault-<versione>-x86_64.AppImage`, eseguibile.
4. [verify-appimage.mjs](../scripts/verify-appimage.mjs) la estrae con `--appimage-extract` e controlla i file dell'app, la libreria fissata, la glibc di ogni binario (al massimo 2.35), che ogni binario incluso sia nominato negli avvisi, che i componenti multimediali siano quelli scelti e `libpulse` non ci sia, il programma da terminale, anche con `cli` dall'AppImage stessa, e, con `--secret-env`, l'assenza dell'api_hash di sviluppo.

**Terminale:** l'AppImage avvia un programma solo, quindi `cli` come prima parola passa la mano a `gramvault-cli` senza aprire la finestra ([command_line.rs](../apps/desktop/src/command_line.rs)). L'avviatore dell'AppImage cambia cartella di lavoro: i percorsi relativi ripartono da `$OWD`, quella dell'utente.

Il plugin GTK imposta un ripiego Adwaita chiaro quando il desktop non chiede quello scuro. GramVault rimuove quel ripiego per consentire il cambio di tema e rispetta `APPIMAGE_GTK_THEME` se impostato dall'utente ([main.rs](../apps/desktop/src/main.rs)). L'AppImage è stata provata in WSL su Fedora 45 il 4 dicembre con un archivio reale, GNOME Keyring e il portale dei file.

## Il Flatpak

Identificativo `io.github.Mik1810.GramVault`, nel formato che Flathub chiede ai progetti su GitHub. [packaging/flatpak](../packaging/flatpak) contiene il manifest e i metadati AppStream. Non si compila niente: [build-flatpak.sh](../scripts/build-flatpak.sh) estrae il `.deb` già verificato in `target/flatpak/deb`, flatpak-builder ne mette i due eseguibili, `libtdjson.so` (senza strip: resta la build fissata), icone, voce del menu, licenza e avvisi sopra il runtime GNOME 51, che porta WebKitGTK, GTK, OpenSSL e zlib, e `flatpak build-bundle` esporta `gramvault-<versione>-x86_64.flatpak` (circa 15 MB). Il bundle punta a Flathub per il runtime: chi lo installa lo scarica da lì. Runtime e SDK si installano senza delta statici e con più tentativi, perché Flathub a volte risponde 503.

- **Permessi**: rete, Wayland con X11 di ripiego, GPU, audio per «Guarda» e «Ascolta» (`pulseaudio`, che comprende il microfono: non usato), portachiavi (`org.freedesktop.secrets`), NetworkManager in sola lettura sul bus di sistema, cartella Download. Gli altri file passano dai portali.
- **Percorsi dei portali**: nella sandbox i file scelti arrivano da `/run/user/<uid>/doc`, collegamento a `/run/flatpak/doc`. Il core non legge mai attraverso un collegamento, quindi l'app risolve le cartelle del percorso nel momento della scelta o del trascinamento ([ipc.rs](../apps/desktop/src/ipc.rs)); un file che è esso stesso un collegamento resta rifiutato. Serve anche fuori da Flatpak, per esempio su Fedora Silverblue, dove `/home` è un collegamento.
- **Dati**: nella cartella dell'app, `~/.var/app/io.github.Mik1810.GramVault/data/gramvault`, separata da quella del `.deb` e dell'AppImage; la chiave nel portachiavi è la stessa.
- [verify-flatpak.mjs](../scripts/verify-flatpak.mjs) installa il bundle, senza runtime, in una cartella Flatpak temporanea e controlla l'elenco chiuso dei file, `libtdjson.so` identica al manifesto, voce del menu e icone rinominate e i permessi, esattamente quelli del manifest.
- **Terminale**: `flatpak run --command=gramvault-cli io.github.Mik1810.GramVault …`, con gli stessi permessi dell'app ([CLI](CLI.md#where-it-is)).

Prova locale: il `.deb` estratto in `target/flatpak/deb`, poi `FLATPAK_WORK=~/flatpak-work bash scripts/build-flatpak.sh target/flatpak/deb <cartella>` su un sistema con flatpak e flatpak-builder (le cartelle di lavoro fuori da `/mnt/c`) e `node scripts/verify-flatpak.mjs <bundle> --unpinned`. Provato su Fedora 45 in WSL il 4 dicembre: portachiavi dalla sandbox, archivio aperto, caricamento dal portale.

## CI

Il workflow [TDLib](../.github/workflows/tdlib.yml) compila TDLib su Ubuntu 22.04 e la salva nella cache, con chiave sulla revisione e sullo script di build; il manifesto della libreria è un suo artefatto (`tdlib-linux-manifest`). Una libreria nuova va registrata come `native/artifacts.linux-x64.json`, e da lì ogni pacchetto deve contenere esattamente quella libreria. Il workflow [Packages](../.github/workflows/packages.yml), su ogni PR verso `main` o lanciato a mano, ripristina la libreria, costruisce `.deb` e AppImage su Ubuntu 22.04, poi il Flatpak dal `.deb` su Ubuntu 24.04, e li verifica senza eccezioni; i pacchetti sono artefatti tenuti 7 giorni, per le prove. Nella CI linuxdeploy gira con `APPIMAGE_EXTRACT_AND_RUN=1`, senza FUSE.

Le dipendenze Rust già compilate stanno in due cache, una per Windows e una comune a `.deb` e AppImage. Le scrive solo `main`: un push che cambia `Cargo.lock`, la toolchain o il workflow costruisce MSI e `.deb` per rinnovarle; PR, prove a mano e release le leggono soltanto. I crate di GramVault si compilano sempre. I pacchetti di Ubuntu si installano con [ci-apt-install.sh](../scripts/ci-apt-install.sh), che interrompe uno scaricamento fermo e riprova.

## Pubblicazione

`.deb`, AppImage e Flatpak escono nella stessa release in bozza dell'MSI, dallo stesso tag ([BUILD_WINDOWS](BUILD_WINDOWS.md#pubblicazione)). La release richiama Packages: stessa libreria in cache, stessa verifica completa, più l'attestazione di provenienza. I pacchetti non entrano mai nel repository.
