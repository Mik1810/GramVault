# Changelog

Il formato segue le sezioni di [Keep a Changelog](https://keepachangelog.com/it/1.1.0/). Le versioni sono pubblicate nelle [Releases](https://github.com/Mik1810/GramVault/releases).

## 0.1.1 — 2 dicembre 2026

### Corretto

- Installer: la pagina della licenza mostra i paragrafi interi con uno spazio uniforme, invece di righe spezzate e spazi doppi.

### Modificato

- Release: niente file `SHA256SUMS.txt` e niente blocco SHA-256 nelle note. GitHub mostra da sé lo SHA-256 dei file allegati, e resta l'attestazione di provenienza.

## 0.1.0 — 2 dicembre 2026

Prima pre-release: installer MSI per Windows, configurazione guidata con le credenziali API dell'utente, licenza AGPL-3.0-or-later. Le voci seguenti, scritte durante lo sviluppo, verranno riordinate con la guida utente (#29).

### Aggiunto

- Formato remoto v1 con parser rigoroso e fixture congelate; reducer con replay persistente e committer seriale.
- Catalogo SQLite con migrazioni verificate (fino a `user_version=7`), navigazione paginata, ricerca per prefisso Unicode e breadcrumb.
- Intenzioni, outbox e stati persistenti; staging con hashing e deduplicazione; upload con ricevute TDLib.
- Scheduler con priorità stabile, limiti per corsia, retry classificati e cancellazione idempotente.
- Download verificato, cache LRU con quarantena, export atomico e apertura con l'applicazione di sistema; limite della cache TDLib.
- Rinomina, spostamento, cestino e ripristino di cartelle come job persistenti con lease sul sottoalbero.
- Import incrementale di cartelle ed export indipendente con manifest, versioni conservate e ripresa.
- Scansione persistente della history, checkpoint in parti verificate, restore con fallback, riferimento portabile e pubblicazione del catalogo ripristinato.
- Adattatore TDLib per history, lettura diretta, download e checkpoint.
- Riconciliazione all'avvio con report di recupero.
- Primitivi del ponte core/GUI e prototipo desktop Tauri (sola lettura).
- Strumento di benchmark del catalogo.

### Limiti noti

- Interfaccia senza azioni di scrittura; nessuna prova sul canale reale per i blocchi GV-13 e successivi; nessun pacchetto di installazione. Vedi [docs/VALIDATION.md](docs/VALIDATION.md).
