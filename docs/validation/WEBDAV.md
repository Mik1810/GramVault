# Archivio leggibile da altre app: prova di WebDAV (#130)

31 dicembre 2026, WSL Ubuntu 26.04, rclone 1.76.1. Archivio finto: catalogo vero, Telegram simulato. Nessun accesso a Telegram. Il codice ([webdav.rs](../../crates/app/src/stream/webdav.rs)) è compilato solo nei test: nelle versioni pubblicate non c'è.

## Confronto

| | WebDAV dentro GramVault | Backend nativo per rclone |
| --- | --- | --- |
| Chi lo usa | rclone, gestori file di Linux, programmi che aprono indirizzi WebDAV | solo chi ha rclone |
| Preparazione | indirizzo, utente e password in un remote `webdav`, `vendor = other` | una versione di rclone che contenga il backend |
| Autenticazione | password verso GramVault, che tiene la sessione di Telegram | la stessa: la sessione resta di GramVault, serve comunque un servizio locale |
| Manutenzione | solo codice nostro, in Rust | anche un modulo in Go con le regole e i tempi del progetto rclone |

**Consiglio: WebDAV.** Il backend nativo non evita il servizio locale (#129), si aggiunge.

## Risultati

| Prova | Esito |
| --- | --- |
| `rclone lsf -R` | tutti i file, con accenti, giapponese, emoji, `%`, `#`, `?`, `+`, `;` |
| `rclone copy` | file normale, vuoto, in tre parti e cifrato in due parti: SHA-256 uguali a quelli dell'archivio |
| Seconda copia | niente da trasferire: dimensione e data bastano |
| Copia a più flussi (`--multi-thread-cutoff 1M`) | SHA-256 uguali |
| `rclone check --download` | 4 file uguali |
| Caricare, cancellare, creare una cartella | rifiutati con 403, rclone dà errore |
| Password sbagliata, altro `Host` | 401 e 403, uguali per file che esistono e che non esistono |
| Telegram che non risponde | le cartelle si leggono, un file dà 504, rclone fallisce e non lascia il file |
| GramVault chiuso | connessione rifiutata |

Ripetere: `RCLONE=<percorso> bash scripts/dev-wsl.sh test -p gramvault-app --lib webdav -- --include-ignored --nocapture`. Senza rclone girano gli altri sei test, anche in CI.

**Trovato con la prova:** a un `MKCOL` rifiutato con 405 rclone risponde che la cartella è stata creata, perché 405 lì significa «esiste già». Le scritture si rifiutano con 403.

## Limiti

- Sola lettura; il cestino e le versioni precedenti non si vedono.
- `Depth: infinity` è rifiutato: rclone e i gestori file chiedono una cartella alla volta.
- rclone non confronta impronte: via WebDAV non conosce SHA-256. Controlla solo la dimensione, oppure rilegge tutto con `--download`.
- Il lettore del player confronta l'impronta con l'archivio solo quando un documento è arrivato tutto, anche dopo averne consegnato i byte. Per una copia non basta.

## Non provato

- Telegram vero: velocità, attese e più file insieme. rclone copia 4 file per volta e divide quelli grandi in più flussi; un documento ha un solo punto di download, che ogni salto sposta (circa 3 s, [STREAMING](STREAMING.md)). Da misurare, probabilmente consigliando `--multi-thread-streams 0`.
- Gestori file di Linux, `rclone mount`, Windows. Il client WebDAV di Windows ha di serie un limite di 50 MB per file.

## Cosa manca per farne una funzione

1. Aprire i file a richiesta: prenotazione dei documenti alla prima lettura, chiusura dopo un po' senza letture, un massimo di file aperti, convivenza con player, coda ed Esplora file. Oggi la finestra ne apre uno per volta. È la parte più grande.
2. Trattenere l'ultimo pezzo finché l'impronta del documento non torna.
3. Interruttore nelle impostazioni, spento di serie; password casuale, conservata come gli altri segreti e sostituibile; porta fissa, altrimenti l'indirizzo cambia a ogni avvio.
4. Archivio cifrato bloccato, cambio di archivio o account: fermare il servizio e le letture in corso.
5. Una ricerca per nome esatto nel catalogo: la prova rilegge la cartella a ogni richiesta.
