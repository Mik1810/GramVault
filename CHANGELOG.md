# Changelog

Il formato segue le sezioni di [Keep a Changelog](https://keepachangelog.com/it/1.1.0/). Non esiste ancora una versione pubblicata.

## Non rilasciato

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
