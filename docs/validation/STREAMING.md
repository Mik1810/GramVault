# Streaming con seek: fase 0, le misure (#117)

23 dicembre 2026, Windows, profilo e canale di test. Video sintetici creati con ffmpeg (1080p, circa 6,5 Mbit/s, 640 s, 496 MiB). Lo strumento di misura e il codice aggiunto all'app erano temporanei e non sono nel repository.

## In breve

TDLib e Telegram reggono lo streaming: la velocità è circa sette volte quella che serve al video, i byte sono sempre corretti e il file si completa anche dopo molti salti. I tempi dopo un salto a freddo e all'avvio sono al limite delle soglie. Si può passare al progetto, tenendo conto dei punti non misurati.

## Player con un file locale (protocollo personalizzato di Tauri)

Risposte di al massimo 1 MiB. Il player chiede sempre `bytes=N-` e avanza in ordine; con l'indice (`moov`) in coda chiede il primo pezzo, poi gli ultimi 416 KiB, poi continua dall'inizio.

| File | Avvio | Salto (mediana / 95° / max, 30 prove) | Pause in 60 s |
| --- | --- | --- | --- |
| MP4, indice in testa | 254 ms | 99 / 141 / 143 ms | 0 |
| MP4, indice in coda | 217 ms | 105 / 162 / 163 ms | 0 |
| MKV (H.264 e AAC) | 253 ms | 117 / 201 / 221 ms | 0 |

Il protocollo e il player non sono quindi il collo di bottiglia. Nessun server locale è servito.

## Telegram

| Misura | Risultato | Soglia |
| --- | --- | --- |
| Download normale (100 MiB) | 5,8 MiB/s | - |
| Salto a freddo, primo MiB (50 prove) | mediana 2,5 s, 95° 4,5 s, max 5,5 s | mediana 2 s, 95° 5 s: **mediana oltre** |
| 1 MiB già scaricato, con `readFilePart` / lettura diretta | 40 ms / 10 ms | - |
| Ultimo di 30 salti in 10 s | 2,4 s dopo l'ultima richiesta | serve l'ultimo: sì |
| Passaggio a un punto vicino all'inizio / alla coda, 256 KiB (10 prove) | mediana 0,9 s / 2,9 s, max 4,0 / 4,9 s | come il salto a freddo: **coda oltre** |
| Avvio di un MP4 con indice in coda (tre letture, 5 prove) | mediana 5,1 s, max 6,9 s | mediana 5 s: **appena oltre** |
| Finestra di download da 1 / 4 / 16 MiB / senza limite | 2,2 / 6,0 / 7,2 / 5,5 MiB/s; attesa massima 3,5 / 0,4 / 0,3 / 0,8 s | almeno 80% del download normale |
| Lettura di tutto il file come un player | 90 s, attesa massima 1,8 s, nessuna oltre 5 s, mai in ritardo sulla riproduzione | nessuna pausa oltre 5 s |
| File completo dopo 10 salti | 91 s, identico all'originale | - |
| Byte confrontati | nessun errore | 100% |
| Rilettura del messaggio a ogni comando | 10 ms | - |
| Spazio dopo una lettura in fondo al file | file sparso: circa 4,8 MiB allocati su 496 | - |

`FLOOD_WAIT` non è osservabile direttamente; nessuna attesa anomala.

## File cifrati, senza Telegram

`crates/protocol/tests/seek.rs`: con `age` il salto funziona. L'intestazione è di 1761 byte; il primo salto lontano dall'inizio legge anche l'ultimo blocco, poi ogni piccola lettura chiede al massimo due blocchi (128 KiB). Un documento troncato dà errore, e dopo una lettura fallita un lettore nuovo riprende.

## Cosa ne segue per il progetto

- Finestre di download di almeno 4 MiB, mai 1 MiB.
- L'avvio e i salti richiedono circa 2-5 s: serve un indicatore di caricamento, e conviene tenere pronti l'inizio e l'indice del file.
- Non serve memorizzare il messaggio per velocizzare i salti.
- Il protocollo di Tauri basta; il server su loopback resta solo per un eventuale player esterno.

## Secondo giro, interrotto su richiesta

- **Salti sotto carico** (un caricamento di 200 MB e un altro download insieme, 40 prove): primo MiB in mediana 2,6 s, 95° 5,2 s, max 7,2 s, byte corretti. Poco peggio che a linea libera (2,5 e 4,5 s): il 95° percentile supera di poco la soglia di 5 s. Durante i 104 s delle prove sono passati 70 MB di download e 48 MB di caricamento.
- Caricati sul canale l'MKV di prova e un file cifrato di 200 MB. Le prove sul cifrato non sono partite: TDLib considerava ancora locale il file appena caricato, e la chiave di prova era solo in memoria, quindi quel file non è più decifrabile.
- Non eseguite: salti senza cancellare la copia locale, seconda sessione, confine tra due parti, player vero alimentato da Telegram, dieci minuti continui, chiusura forzata, app sotto carico. Il film che l'utente stava guardando in streaming avrebbe falsato le misure.

**Per riprendere:** lo strumento è salvato fuori da Git in `target/stream-test/probe-code/`. Prima di rilanciarlo: cercare i documenti con `documents()` (la prima pagina della cronologia può essere incompleta), salvare la chiave del file cifrato e spostare la sorgente prima di avviare il caricamento successivo. Linux richiede un accesso a Telegram fatto dall'utente.

## Non misurato

- Lettura attraverso il driver dell'app con caricamenti e download in corso.
- Player vero alimentato da Telegram: avvio e salti sono stati misurati separatamente.
- Archivio cifrato su Telegram, file in più parti, MKV sul canale.
- Lettura continua di 10 minuti: il file si scarica in circa 90 s. Una seconda sessione per i salti.
- Residui dopo una chiusura forzata. Linux.

Sul canale di test restano, come documenti con didascalia e non come file dell'archivio, il video di prova, l'MKV e il file cifrato.
