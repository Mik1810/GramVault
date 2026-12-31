# Archivio leggibile da altre app: prova di WebDAV (#130)

31 dicembre 2026, WSL Ubuntu 26.04, rclone 1.76.1. Prima su un archivio finto (catalogo vero, Telegram simulato), poi sul canale di prova in sola lettura. Il codice ([webdav.rs](../../crates/app/src/stream/webdav.rs)) è compilato solo nei test e nella CLI da sviluppatore: nei pacchetti non c'è.

## Confronto

| | WebDAV dentro GramVault | Backend nativo per rclone |
| --- | --- | --- |
| Chi lo usa | rclone, gestori file di Linux, programmi che aprono indirizzi WebDAV | solo chi ha rclone |
| Preparazione | indirizzo, utente e password in un remote `webdav`, `vendor = other` | una versione di rclone che contenga il backend |
| Autenticazione | password verso GramVault, che tiene la sessione di Telegram | la stessa: la sessione resta di GramVault, serve comunque un servizio locale |
| Manutenzione | solo codice nostro, in Rust | anche un modulo in Go con le regole e i tempi del progetto rclone |

**Consiglio: WebDAV.** Il backend nativo non evita il servizio locale (#129), si aggiunge.

## Risultati sull'archivio finto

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

## Misure sul canale di prova

31 dicembre 2026, Windows, TDLib 1.8.72, `gramvault-cli webdav` su Windows e rclone in WSL. Sessione nuova a ogni prova, quindi niente già scaricato. SHA-256 sempre uguali a quelli dell'archivio.

| Prova | Esito |
| --- | --- |
| 200 MB, scaricati da GramVault (`gramvault-cli download`) | 79 s, avvio e verifica compresi |
| 200 MB, rclone a un flusso, due volte | 67 e 69 s, circa 3 MB/s |
| 200 MB, rclone a quattro flussi | 63 s |
| 18 file, 95 MB, quattro per volta / uno per volta | 32 s / 36 s |
| 50 file da 10 byte, quattro per volta | 7 s |
| 2,2 GB in due parti, quattro flussi (il comportamento di serie di rclone) | **fallisce dopo 60 s**: 504 |
| 2,2 GB in due parti, un flusso, solo i primi 40 s | 98 MiB, nessun errore |
| Aprire un file | 20-110 ms |

- La velocità è quella di GramVault: quel giorno il limite era la linea (altre volte 5-7 MB/s).
- **Quattro flussi su un file oltre 256 MB:** decide la lettura più recente, le altre aspettano e scadono dopo 60 s. Con `--multi-thread-streams 0` non succede. Una funzione vera deve far aspettare le altre finché il download avanza.
- Dopo 50 file piccoli è rimasta in TDLib una copia da 10 byte, finita di scaricare mentre veniva cancellata.
- Canale invariato: stessa ultima modifica (373), nessuna operazione in attesa.
- L'archivio cifrato di prova non è stato letto dal vero: il suo catalogo è di una versione precedente e la CLI non lo aggiorna.

Ripetere, con GramVault chiuso: `gramvault-cli --data-dir <dati> webdav --archive <nome>`. Stampa indirizzo, utente e password, e finisce quando si chiude lo standard input.

## Limiti

- Sola lettura; il cestino e le versioni precedenti non si vedono.
- `Depth: infinity` è rifiutato: rclone e i gestori file chiedono una cartella alla volta.
- rclone non confronta impronte: via WebDAV non conosce SHA-256. Controlla solo la dimensione, oppure rilegge tutto con `--download`.
- Il lettore del player confronta l'impronta con l'archivio solo quando un documento è arrivato tutto, anche dopo averne consegnato i byte. Per una copia non basta.

## Non provato

- Il file da 2,2 GB intero, e un file cifrato dal canale vero.
- Gestori file di Linux, `rclone mount`, Windows. Il client WebDAV di Windows ha di serie un limite di 50 MB per file.

## Cosa manca per farne una funzione

1. Convivenza con player, coda ed Esplora file: la prova apre i file a richiesta, fino a 16, e li chiude dopo 30 s senza letture, ma ha la sessione tutta per sé. È la parte più grande.
2. Letture in attesa che non scadono mentre il download avanza.
3. Trattenere l'ultimo pezzo finché l'impronta del documento non torna.
4. Interruttore nelle impostazioni, spento di serie; password casuale, conservata come gli altri segreti e sostituibile; porta fissa, altrimenti l'indirizzo cambia a ogni avvio.
5. Archivio cifrato bloccato, cambio di archivio o account: fermare il servizio e le letture in corso.
6. Una ricerca per nome esatto nel catalogo: la prova rilegge la cartella a ogni richiesta.
