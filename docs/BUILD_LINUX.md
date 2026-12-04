# Build per Linux e pacchetto .deb

GramVault per Linux (#60) è la stessa app Tauri su WebKitGTK. Sistemi supportati: Ubuntu 22.04 e Debian 12 o successive, e derivate, solo x86_64. Il pacchetto lo produce la CI; le build locali servono solo per provare.

## Cosa cambia rispetto a Windows

- **TDLib**: `libtdjson.so`, caricata con `dlopen` da un percorso assoluto, accanto all'eseguibile o in `/usr/lib/gramvault` ([ffi.rs](../crates/telegram/src/ffi.rs), [live.rs](../apps/desktop/src/live.rs)). OpenSSL e zlib sono librerie di sistema, da cui il pacchetto dipende.
- **Segreti**: al posto di DPAPI una chiave casuale nel portachiavi di sistema (Secret Service: GNOME Keyring, KWallet) sigilla con XChaCha20-Poly1305 la chiave del database e le credenziali API ([secrets.rs](../crates/platform/src/secrets.rs)). Senza portachiavi predefinito l'app lo crea; senza Secret Service non salva nulla e lo dice.
- **Selettori di file**: XDG Desktop Portal (rfd con `xdg-portal`).
- **Cartella dati**: `~/.local/share/gramvault`. Download in quella indicata da xdg-user-dirs, altrimenti `~/Downloads`.
- **WSL**: l'app imposta da sola `WEBKIT_DISABLE_DMABUF_RENDERER=1` quando trova `WSL_DISTRO_NAME`, perché in WSLg il renderer DMA-BUF di WebKitGTK lascia la finestra vuota.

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

1. [prepare-deb.mjs](../scripts/prepare-deb.mjs) controlla `libtdjson.so` contro [native/artifacts.linux-x64.json](../native/artifacts.linux-x64.json) e la glibc che richiede (al massimo 2.35, quella di Ubuntu 22.04), e scrive `target/deb/THIRD_PARTY_NOTICES.txt` con i crate Linux. Gli avvisi sono generati da [third-party-notices.mjs](../scripts/third-party-notices.mjs), lo stesso modulo dell'MSI.
2. `tauri build --bundles deb`. Contenuto: `/usr/bin/gramvault-desktop`, `/usr/lib/gramvault/libtdjson.so`, licenza e avvisi in `/usr/share/doc/gramvault`, icone e voce nel menu. Dipendenze: `libwebkit2gtk-4.1-0`, `libgtk-3-0`, `libssl3 | libssl3t64` (Ubuntu 24.04 e successive hanno la seconda), `zlib1g`, `xdg-desktop-portal`; consigliati un portachiavi e un backend del portale.
3. [finalize-deb.sh](../scripts/finalize-deb.sh) chiama il pacchetto `gramvault` (Tauri lo chiamerebbe `gram-vault`, senza un'opzione per cambiarlo), elenca ogni dipendenza una volta e rende 0644 i file di dati.
4. [verify-deb.mjs](../scripts/verify-deb.mjs) controlla campi di controllo, l'elenco chiuso di 10 file con permessi e proprietario, la libreria fissata, la glibc e, con `--secret-env`, l'assenza dell'api_hash di sviluppo.

## CI

Il workflow [TDLib](../.github/workflows/tdlib.yml) compila TDLib su Ubuntu 22.04 e la salva nella cache, con chiave sulla revisione e sullo script di build; il manifesto della libreria è un suo artefatto (`tdlib-linux-manifest`). Una libreria nuova va registrata come `native/artifacts.linux-x64.json`, e da lì ogni pacchetto deve contenere esattamente quella libreria. Il workflow [Packages](../.github/workflows/packages.yml), su ogni PR verso `main` o lanciato a mano, ripristina la libreria, costruisce il `.deb` e lo verifica senza eccezioni; il pacchetto è un artefatto tenuto 7 giorni, per le prove.

## Pubblicazione

Il `.deb` esce nella stessa release in bozza dell'MSI, dallo stesso tag ([BUILD_WINDOWS](BUILD_WINDOWS.md#pubblicazione)). La release richiama Packages: stessa libreria in cache, stessa verifica completa, più l'attestazione di provenienza. Il pacchetto non entra mai nel repository.
