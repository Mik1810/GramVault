# Streaming con seek: fase 0, le misure (#117)

23 dicembre 2026, Windows, profilo e canale di test. Video sintetici creati con ffmpeg (1080p, circa 6,5 Mbit/s, 640 s, 496 MiB). Lo strumento di misura e il codice aggiunto all'app erano temporanei e non sono nel repository.

## In breve

TDLib e Telegram reggono lo streaming: la velocità è circa sette volte quella che serve al video, i byte sono sempre corretti e il file si completa anche dopo molti salti. I tempi dopo un salto a freddo e all'avvio sono al limite delle soglie, anche per i file cifrati, dove la decifratura non pesa. Si può passare al progetto. I due problemi del driver emersi nel secondo giro (richieste ferme per 35 s dopo un caricamento, coda bloccata da richieste ravvicinate) sono corretti.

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

`crates/protocol/tests/seek.rs`: con `age` il salto funziona. L'intestazione è di 1761 byte; un salto a un multiplo esatto di 64 KiB legge anche l'ultimo blocco, e ogni piccola lettura chiede al massimo due blocchi (128 KiB). Un documento troncato dà errore, e dopo una lettura fallita un lettore nuovo riprende.

## Cosa ne segue per il progetto

- Finestre di download di almeno 4 MiB, mai 1 MiB.
- L'avvio e i salti richiedono circa 2-5 s: serve un indicatore di caricamento, e conviene tenere pronti l'inizio e l'indice del file.
- Non serve memorizzare il messaggio per velocizzare i salti.
- Il protocollo di Tauri basta; il server su loopback resta solo per un eventuale player esterno.

## Secondo giro (23 e 24 dicembre 2026)

Il primo tentativo è stato interrotto perché l'utente stava guardando un film in streaming; il 24 dicembre le prove sono state completate. Tutti i byte confrontati erano corretti.

| Misura | Risultato | Soglia |
| --- | --- | --- |
| Salto a freddo durante un caricamento e un altro download (40 prove) | mediana 2,3 s, 95° 4,1 s, max 4,4 s | 2 s / 5 s: **mediana oltre** |
| Salti senza cancellare la copia locale (30) | mediana 2,6 s, 95° 4,2 s | come sopra |
| Seconda sessione (30) | mediana 2,5 s, 95° 5,0 s, max 6,8 s | come sopra |
| Cifrato: apertura, sola intestazione (10) | mediana 2,7 s, max 4,3 s | una volta per file |
| Cifrato: salto, un solo intervallo, 1 MB decifrato (40) | mediana 3,0 s, 95° 4,2 s; decifratura 1 ms | mediana 2 s: **oltre**, come i file normali |
| File in parti, parte successiva chiesta al confine / in anticipo (5) | mediana 0,6 s / 7 ms | chiederla in anticipo |
| Player alimentato da Telegram, MP4: avvio; salti (30) | 2,1 s; mediana 2,0 s, 95° 5,2 s, max 7,0 s | nessuna pausa in 60 s |
| Player alimentato da Telegram, MKV: avvio; salti (30) | 1,2 s; mediana 0,2 s, 95° 3,9 s, max 6,5 s | 2 fotogrammi persi su 2587 |
| Dieci minuti continui | 3270 MB, tra 5,0 e 5,8 MB/s al minuto, attesa massima 4,0 s | nessuna oltre 5 s |
| Chiusura forzata a metà download | restano 142 MB; `deleteFile` al riavvio li rimuove | pulizia da prevedere |

### App sotto carico (driver vero, senza finestra)

Un file di 200 MB caricato come voce dell'archivio di prova (poi nel cestino), mentre ogni 1,3 s si chiedeva lo stato. A riposo una richiesta costa 11-12 ms. Durante i 405 s del caricamento: mediana 9 ms, 95° 14 ms, ma **una richiesta ha atteso 35 s**, verso la fine. Il responsabile, dal registro dell’archivio (`channel_recheck`, `elapsed_ms` 35383), era il controllo periodico del canale: per risolvere l’invio appena fatto riscaricava l’intero documento e aspettava. Corretto il 24 dicembre: i controlli avviati dal driver lasciano la rilettura alla coda (`without_waiting_to_verify`). Coperto da un test con il backend finto. Rimisurato con l’app vera: nella stessa situazione (un invio in sospeso) il controllo è durato 0,28 s e nessuna richiesta ha atteso più di 0,2 s.

**La coda si fermava con richieste frequenti.** Il driver lavorava sulla coda solo quando per un intervallo (al più 1 s) non arrivava alcun comando: con una richiesta ogni 500 ms un'operazione è rimasta in coda per 10 minuti con zero tentativi. Corretto il 24 dicembre: la scadenza del lavoro resta fissa mentre arrivano comandi; controlli e pulizie aspettano ancora una pausa. Le letture di un player conviene comunque che non passino dai comandi del driver.

**Checkpoint, corretto il 24 dicembre.** Aspettava i propri caricamenti senza servire comandi. Ora, automatico o chiesto a mano, avanza di un invio o di un controllo per volta. Con l’app vera, forzando parti da 40 KB e conferme in ritardo sull’archivio di prova: 14 parti più la radice in 46 s, richieste entro 21 ms, ripristino di verifica identico. La coda, con una richiesta ogni 400 ms, ha caricato 20 MiB in 44 s (prima restava ferma). L’impronta di una parte da 1900 MiB richiede 0,9 s; per 100.000 nodi la lettura dei record è 0,46 s (GV-26).

### Come leggere un file cifrato in streaming

Un salto si fa con un solo intervallo di testo cifrato: intestazione (circa 1,7 KB, diversa da file a file, da tenere in memoria) più i blocchi da 65552 byte che coprono i byte richiesti. Con `age` l'ultimo blocco serve solo per salti a multipli esatti di 64 KiB o dalla fine.

## Non misurato

- Linux (serve un accesso a Telegram fatto dall'utente).
- Archivio cifrato o file in parti con il player vero.

Sul canale di test restano, come documenti con didascalia e non come file dell'archivio, i video di prova e tre file cifrati di prova. Lo strumento di misura è conservato fuori da Git in `target/stream-test/probe-code/`.

## Passi 1 e 2 del piano (25 dicembre 2026)

**Ricevitore di TDLib.** Con la coda degli aggiornamenti piena il thread non inviava né riceveva: riprodotto con un test, si fermava dopo 322 aggiornamenti non letti. La coda passa da 256 a 8192: stessa coda, stesso ordine. Sposta il limite (circa 3 minuti di consumatore fermo a 50 aggiornamenti al secondo), non lo toglie: il lettore dello streaming deve comunque consumare gli aggiornamenti senza dipendere dal driver.

**Linux (WSL, Ubuntu 26.04, WebKitGTK 2.52), programma di prova in Python con le stesse API usate da Tauri, file locali:**

| Via | WebM (VP8) | MP3 | MP4 (H.264) |
| --- | --- | --- | --- |
| Protocollo personalizzato | non parte (errore 4) | non parte | non parte |
| Server su 127.0.0.1 | parte in 0,2 s, salti circa 0,1 s | parte, salti immediati | parte in 0,2 s, salti entro 0,1 s, con `gstreamer1.0-libav` |

Su Linux serve quindi il server su loopback con identificativo casuale. Da decidere come fornire il decodificatore H.264 in AppImage e deb; non provato dentro l’app Tauri. L’MP4 è stato provato con il pacchetto estratto in una cartella temporanea, non installato; senza, non parte.

## Passo 3 del piano: file in uso (25 dicembre 2026)

Un lettore prenota un file di TDLib con `LiveSession::lease_file` (per `remote.unique_id`). Finché è prenotato, coda, Esplora file e verifiche non ne spostano l’intervallo di download né la copia, rispondono «in corso» invece di aspettare, non lo cancellano, e la cache non si ottimizza. Senza prenotazioni non cambia nessuna richiesta a TDLib. Coperto da test sul registro; i punti che lo consultano non si possono provare senza TDLib e andranno provati con il player.

Da tenere presente nei passi successivi: la coda dei download lavora un elemento alla volta, quindi un elemento prenotato in testa ferma quelli dietro; alla chiusura il lettore deve cancellare lui la copia (`release` dice se può), e `Drop` non può farlo.

## Passo 4 del piano: motore per un documento (25 dicembre 2026)

`crates/app/src/stream.rs`. `LiveVault::open_stream` prenota il file e restituisce un lettore che chiede a TDLib per conto suo (`Client::requests`), senza passare dal driver. Per ora solo file normali in un documento.

- Un solo lettore per file. Decide la lettura più recente; una superata riceve risposta dopo, e può spostare il download solo dopo 2 s senza altre letture.
- Una lettura entro 2 MiB da ciò che è già arrivato aspetta, più lontano sposta il download.
- Solo byte confermati da TDLib; ogni lettura finisce entro 60 s; un download che TDLib abbandona 5 volte di fila dà errore.
- Quando il file è completo si confronta l'impronta con quella dell'archivio: se non torna, le letture si fermano.
- Alla chiusura il download si ferma e la copia si cancella, salvo che la aspetti un'altra parte dell'app.

**Canale vero, Windows, con chi possiede la sessione fermo per tutta la prova:**

| Prova | Risultato |
| --- | --- |
| File da 20 MB, tre salti e poi tutto | 6,4 s, identico all'impronta del catalogo |
| Apertura e primi 128 KB (file da 200 MB) | 19 ms + 0,3 s |
| 40 MB di seguito | 6,9 MB/s, attesa massima 0,33 s per MB |
| Salti a freddo, 256 KB (12) | mediana 3,0 s, massimo 4,2 s (in una prova precedente 2,2 e 5,7 s) |
| Dopo 20 salti abbandonati di fila | 2,5 s |
| Seconda apertura dello stesso file | rifiutata con un errore chiaro |
| Copia cancellata alle spalle di TDLib | riconosciuta, si riscarica |
| Dopo la chiusura | nessun file rimasto nella cartella di TDLib |

Il salto a freddo resta sopra la soglia di 2 s. Non provati dal vivo: un file appena caricato nella stessa sessione, il lettore insieme a coda ed Esplora file sullo stesso file, la rete che cade. Chi apre deve chiudere il lettore a cambio di archivio, blocco e permessi persi: è il passo 5.

## Passo 5 del piano: player su Windows (25 dicembre 2026)

La finestra apre un file con `stream_open` e riceve un identificativo casuale; l’elemento video legge da `http://gvstream.localhost/<identificativo>`, servito dall’app a pezzi di 512 KiB. Un solo file aperto per volta. Si chiude cambiando selezione, archivio o account, uscendo, e dopo tre controlli di accesso rifiutati di fila.

- Un errore chiude subito il file, così non trattiene la coda dei download.
- Un contenuto diverso dall’impronta dell’archivio ferma la riproduzione, anche se era già arrivato tutto.
- Con la finestra nell’area di notifica la riproduzione va in pausa.
- Un aggiornamento dell’elenco non ferma ciò che si sta guardando.
- Su Linux il pulsante non c’è: serve il server su loopback.

**App vera, compilazione di rilascio, canale di prova, file sintetici caricati nella stessa sessione (MP4 H.264 da 61 MB e 150 s, MP3 da 2,9 MB e 180 s):**

| Prova | Risultato |
| --- | --- |
| Da «Guarda» alla prima immagine | 2,1 s |
| Sei salti | da 0,1 a 4,0 s |
| 15 s di seguito | nessuna attesa, 0 fotogrammi persi su 412 |
| Da «Ascolta» al suono | 1,5 s |
| «Scarica» durante la riproduzione | 7,9 s, file identico all’originale, il film continua |
| Chiusura, cambio di file, uscita dall’app a film aperto | nessun file rimasto nella cartella di TDLib |

Non provati dal vivo: rete che cade, permessi tolti, contenuto alterato, chiusura forzata dell’app, film più grandi o con bitrate più alto, Esplora file sullo stesso file.

## Passo 6 del piano: file in parti e archivi cifrati (25 dicembre 2026)

Il lettore vede un file come un elenco di documenti, ciascuno cifrato o no, e ne scarica uno per volta. Una risposta non attraversa mai il confine tra due documenti: il player chiede il resto da lì.

- **Parti:** a meno di 32 MiB dalla fine di una parte, se il resto è già arrivato, comincia la successiva.
- **Cifrati:** servono l’intestazione del documento e i blocchi da 64 KiB intorno ai byte chiesti; ogni blocco è autenticato con la sua posizione, prima di arrivare al player. Le intestazioni delle altre parti si prendono in anticipo.
- **Integrità:** ogni documento completo si confronta con l’impronta di ciò che è conservato sul canale. A differenza di «Scarica» non si ricalcolano l’impronta del testo in chiaro né quella del file intero: chi guarda un film di solito non lo scarica tutto. Per i file non cifrati i byte si vedono prima del controllo, come già al passo 4.
- **Coda:** se un download aspetta una parte che il player tiene aperta, il player la completa quando non ha altro da scaricare. Una richiesta non ripetuta per 60 s conta come abbandonata.

**Canale vero, Windows, motore senza finestra, file già presenti negli archivi di prova:**

| Prova | Risultato |
| --- | --- |
| Cifrato da 6 MB: primi byte in mezzo al file | 1,1 s |
| Cifrato, tutto il contenuto | identico all’impronta del catalogo |
| Due parti, 2,1 GB: apertura e primi byte | 83 ms + 0,37 s |
| Salto dentro la prima parte / nella seconda | 0,5 s / 0,9 s |
| Fine del file | 2,9 s |
| Attraverso il confine, 8 MB | 4,0 s per il salto, poi al massimo 0,39 s |
| Confronto con l’originale | nessuna differenza |
| Dopo la chiusura (56 ms) | nessun file rimasto nella cartella di TDLib |

Non provati dal vivo in questo passo: un video in parti nel player, un file cifrato in parti, la coda che aspetta una parte aperta (video cifrato e coda: vedi il passo 7). Coperti dai test con un TDLib simulato.

## Passo 6 del piano: Linux (25 dicembre 2026)

WebKitGTK riproduce solo da HTTP: per ogni file aperto l'app ascolta su una porta casuale di 127.0.0.1 ([loopback.rs](../../crates/app/src/stream/loopback.rs)). Risponde solo a chi conosce l'indirizzo segreto di quel file e con l'`Host` esatto, senza permessi per altre origini; finisce entro mezzo secondo dalla chiusura.

- **Copia su disco evitata:** se si chiede di riprodurre prima che la sorgente sia pronta, WebKitGTK scarica l'intero file in `/var/tmp/WebKit-Media-*`, in chiaro anche per un archivio cifrato (visto: 61 MB su 61). Con `preload="metadata"` e l'avvio dopo i metadati non succede. Nessuna variabile d'ambiente di WebKitGTK lo spegne.
- **Lo stesso dopo la fine (26 dicembre):** se il film arriva alla fine e lo si fa ripartire o si torna indietro, WebKitGTK scarica comunque tutto in `/var/tmp`, e `load()`, tornare all’inizio prima di riprodurre o rimettere la sorgente non bastano. Con un elemento nuovo non succede: è quello che fa ora il player su Linux. Provato fuori dall’app e nell’app vera (archivio in chiaro, MP4 da 20 s, ripartenza dall’inizio e da 3 s; archivio cifrato, MP4 da 150 s e 61 MB, dall’inizio e da 40 s), guardando ogni 0,2 s.
- **Decodificatori:** quelli di sistema; `gstreamer1.0-libav` è tra i pacchetti consigliati del `.deb`. Se mancano, al posto di «Guarda» c'è una spiegazione.
- **AppImage:** contiene GStreamer 1.20.3, compilata su Ubuntu 22.04, e nessun componente. Quelli di Ubuntu 26.04 e Fedora 45 (1.28) non si caricano con quella libreria (`undefined symbol: gst_vec_deque_free`, `g_once_init_leave_pointer`…). Resta solo «Scarica», con il consiglio di usare il `.deb`.

**WSL, Ubuntu 26.04, WebKitGTK 2.52.6, componente vero del player, server vero, file letti dal PC e non da Telegram:**

| Prova | Risultato |
| --- | --- |
| MP3, WebM: avvio / salti | 0,25-0,3 s / 0,1-0,3 s |
| MP4 H.264/AAC con libav: avvio / salti | 0,3 s / 0,1-0,3 s |
| File temporanei di WebKit durante la riproduzione | nessuno, guardando ogni 0,2 s |
| Senza libav | MP3 e WebM si riproducono, per l'MP4 il messaggio |
| Librerie dell'AppImage 1.7.1 con l'app nuova | il messaggio per l'AppImage |

**Pacchetti, stesso giorno:**

- **Flatpak** (Fedora 45 in WSL, runtime GNOME 51 con `codecs-extra`, app di prova nella sandbox, file letti dal PC): MP3 e MP4 H.264 si riproducono, con salti e pausa, senza file `WebKit-Media`. Il pacchetto non aveva `--socket=pulseaudio` e non si sentiva nulla; con quel permesso, ora aggiunto, nel server audio compare il flusso della riproduzione.
- **`.deb`** costruito in WSL su Ubuntu 26.04 (`--unpinned`): `verify-deb` passa e `apt-get -s install` aggiunge da sé `gstreamer1.0-libav`.

Non provati: un archivio vero nella finestra Linux (il portachiavi di WSL era bloccato), l'installazione effettiva del `.deb`, altre versioni di WebKitGTK.

## Passo 7 del piano: pulizia dopo un blocco (25 dicembre 2026)

Prima, dopo una chiusura forzata restava solo il limite della cache di TDLib: ogni 10 minuti, sopra 256 MiB e solo per i file fermi da un'ora. Ora i documenti aperti sono annotati e le loro copie si cancellano alla riapertura ([CACHE.md](../CACHE.md)).

Coperto dai test: la nota, che sopravvive a chi l'ha scritta, si ripara se è rovinata e non si perde se per un momento non si legge.

**App vera su Windows, profilo di prova, processo terminato mentre `prova-film` (61 MB) si guardava:**

| Momento | Copia in `files/temp` | Nota |
| --- | --- | --- |
| Senza la pulizia, dopo la chiusura forzata | resta | non esisteva |
| Con la pulizia, durante la riproduzione | presente | presente |
| Dopo la chiusura forzata | resta | resta |
| 9 s dopo la riapertura | sparita | sparita |

TDLib ricorda quindi il file parziale anche dopo un blocco. Lo stesso, con la copia già completa in `files/documents`: resta dopo la chiusura forzata, sparisce alla riapertura.

**Altre prove con l'app vera, stesso giorno:**

| Prova | Risultato |
| --- | --- |
| `prova-film` in coda mentre si guarda, player chiuso dopo 0,7 s | download finito in 17 s, SHA-256 uguale all'originale |
| `prova-film` in un archivio cifrato: avvio | 3,2 s |
| Salti a 120, 30, 140 e 10 s | 1,5 / 4,4 / 1,1 / 0,2 s |
| 12 s di riproduzione | nessuna attesa, 0 fotogrammi persi su 333 |
| Chiusura forzata durante il video cifrato | la copia rimasta è quella cifrata (`.age`); sparita alla riapertura |

**Connessione che cade, stesso giorno** (app di prova che dice a TDLib `networkTypeNone`; la rete del PC resta attiva):

| Prova | Risultato |
| --- | --- |
| Salto a 130 s senza rete, rete tornata dopo una decina di secondi | il player mostra l'attesa, poi riparte da solo entro 2 s |
| Senza rete più a lungo | dopo 60 s: «Telegram non ha inviato il file in tempo», con «Riprova» |
| «Riprova» con la rete tornata | riprende dallo stesso punto (130 s) entro 4 s |
| Player chiuso dopo la ripresa | copia e nota eliminate |

Non provati: spegnimento del PC, film in più parti nel player, rete lenta o instabile, archivio vero su Linux.

## AppImage con i propri componenti (30 dicembre 2026)

WSL, librerie di Ubuntu 22.04 (GStreamer 1.20.3, WebKitGTK 2.50.4), pacchetto composto con linuxdeploy di Tauri, avviato dal suo AppRun; file letti dal PC, non da Telegram.

| Prova | Risultato |
| --- | --- |
| MP4 (H.264, HEVC), MKV, WebM, MP3, M4A, FLAC, WAV: avvio e due salti, componente vero del player | 8 su 8 |
| Due salti ravvicinati nei video, con la `libpulse` di Ubuntu 22.04 inclusa | 11 su 13 nell'ultima serie: il video resta fermo |
| Gli stessi, senza traccia audio | 13 su 13 |
| Gli stessi, con la `libpulse` del sistema | 39 su 39 (Ubuntu 26.04), 20 su 20 (Fedora 45) |
| Un salto in Ogg e Opus, senza rimedio | persi 9 su 10; con il WebKitGTK di Ubuntu 26.04, 2 su 10 |
| Salti in Ogg e Opus con il player corretto e la durata nota | 46 su 46 |
| File `WebKit-Media` in `/var/tmp` | nessuno |
| AppImage della CI (run Packages 52782865228 sul commit `5ed1076`, 164 MB): avvio e chiusura con una cartella dati vuota, gli 8 formati, altri 8 video, avvisi di licenza | tutto riuscito |
| Ogg e Opus con la stessa AppImage | 4 su 6: i 2 persi sono l’Opus sintetico senza durata |

- WebKitGTK segna «in riproduzione» anche quando resta fermo: il video segue l'orologio dell'uscita audio, che con la libreria vecchia non ripartiva.
- Pausa e ripresa sbloccano Ogg e Opus, ma a volte da un altro punto; un elemento nuovo torna a quello chiesto.
- Di un Opus sintetico, a volte, WebKitGTK non trova la durata, anche quello di sistema: la barra resta spenta e il file si ascolta dall'inizio.

**Con un archivio vero** (31 dicembre, AppImage della CI in WSL, «GramVault prova 2026-11-30» ricostruito dal canale, solo lettura): MP4 da 60,4 MB avviato, portato a 5 e a 26 secondi e visto fino alla fine; MP4 da 7,8 MB avviato; vocale OGG di un secondo riprodotto per intero. Nessuna operazione partita verso il canale, nessun file `WebKit-Media`.

- Difetto trovato: con il player largo compare la barra orizzontale dell’elenco, che copre l’ultima riga: il clic lì toglie la selezione invece di scegliere il file (3 su 3). Corretto lo stesso giorno, provato con WebKitGTK su dati finti: prima i 20 pixel in basso della riga non rispondevano, ora rispondono tutti i 7 punti provati.

Non provati: PipeWire, il suono all’orecchio.
