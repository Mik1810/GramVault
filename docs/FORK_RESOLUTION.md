# Uscire da un conflitto tra due PC (STORAGE-03)

Progetto del 12 dicembre 2026. Fino alla versione 1.3 un archivio in cui due PC hanno scritto nello stesso momento resta in sola lettura per sempre. Questo documento descrive come uscirne.

## Il problema

Ogni modifica sul canale ha un numero progressivo (`seq`) e l'impronta della modifica precedente (`prev_event_hash`): le modifiche formano una catena. Il protocollo v1 ammette un solo PC che scrive. Se due PC scrivono nello stesso momento, sul canale finiscono due modifiche con lo stesso numero agganciate alla stessa precedente, e la catena si sdoppia in due rami.

Fino alla 1.3 il catalogo rileva lo sdoppiamento ([reducer](../crates/protocol/src/reducer.rs)), salva il motivo `event_fork` e da lì rifiuta ogni modifica, per sempre. Una ricostruzione dal canale applica un ramo fino allo sdoppiamento e si ferma, sempre in sola lettura. Lo sdoppiamento resta corto: ogni PC smette di scrivere appena se ne accorge, entro pochi secondi da STORAGE-02.

## La regola

**Allo sdoppiamento vale il ramo la cui prima modifica è arrivata prima sul canale.** Telegram numera i messaggi di un canale nell'ordine in cui li riceve, e quell'ordine è lo stesso per tutti i PC: ognuno arriva da solo alla stessa scelta, senza scrivere niente di nuovo sul canale.

Definizioni:

- due modifiche sono **sorelle** quando hanno lo stesso numero e la stessa modifica precedente, ma impronte diverse: lì la catena si sdoppia;
- un **ramo** è la catena che parte da una sorella e prosegue seguendo le impronte;
- vince la sorella con il **messaggio più vecchio** (numero di messaggio più basso); il suo ramo resta, l'altro viene **messo da parte**.

Una modifica messa da parte non cambia il catalogo, ma non lo blocca: il catalogo ne ricorda l'impronta, il numero, il messaggio e l'operazione. Ogni modifica che si aggancia a una modifica messa da parte finisce anche lei da parte. Rileggere lo stesso messaggio dà sempre lo stesso esito.

Il riconoscimento usa i messaggi e le impronte verificate, non il numero scritto nella didascalia. Una modifica falsa pubblicata nel canale con un numero vecchio arriva per forza dopo quella vera: perde e non blocca più l'archivio, come invece succedeva fino alla 1.3.

## Il PC vincente e il PC perdente

- **PC vincente**: ha applicato la sorella più vecchia. Quando arriva l'altra la mette da parte, insieme a tutto il suo ramo, e resta scrivibile.
- **PC perdente**: ha applicato la sorella più recente, di solito la sua. Quando arriva quella più vecchia, il catalogo resta in sola lettura (motivo `event_fork`) e registra che questo PC ha perso lo sdoppiamento. Lo stesso vale se la modifica da mettere da parte è una delle sue: le sue operazioni già confermate non sono più nel ramo valido.

Il PC perdente si riallinea ricostruendo il catalogo dal canale (fase 2). Lo stesso succede in un caso raro: un PC che ha applicato la sorella più recente perché la conferma della propria, più vecchia, è arrivata dopo. La ricostruzione segue la regola e lo porta sul ramo giusto.

Restano bloccati come prima, perché non sono uno sdoppiamento tra sorelle:

- una modifica con un numero già usato ma agganciata a una precedente diversa, che non è messa da parte;
- uno sdoppiamento tra modifiche ancora in attesa di quelle mancanti prima di loro;
- un'operazione locale che non corrisponde alla modifica confermata sul canale.

## Ricostruzione e checkpoint

Una ricostruzione dal canale legge le modifiche dalla più vecchia: applica per prima la sorella vincente e mette da parte l'altra, senza bisogno di altro.

Un checkpoint creato dal PC perdente dopo lo sdoppiamento contiene il ramo sbagliato. Lo si riconosce durante la ricostruzione: arriva la sorella più vecchia di una modifica del checkpoint. La ricostruzione scarta quel checkpoint e riprova con il successivo, o dall'avvio dell'archivio.

## Archivi già bloccati

La migrazione allo schema 19 riesamina gli archivi bloccati per `event_fork` dalle versioni precedenti: toglie il blocco e segna da rileggere le modifiche rifiutate. Il controllo del canale successivo le rilegge con la regola: il PC vincente torna scrivibile, quello perdente torna in sola lettura con lo sdoppiamento registrato, e un caso che non è uno sdoppiamento tra sorelle torna bloccato come prima.

## Compatibilità

È un cambio di regola del protocollo v1: fino alla 1.3 uno sdoppiamento blocca l'archivio. Le versioni nuove si mettono d'accordo tra loro. Un PC con la 1.3 resta in sola lettura sugli archivi sdoppiati finché non viene aggiornato e non scrive niente. Nessun documento nuovo sul canale.

## Fasi

### Fase 1: la regola

Catalogo: sorelle, rami e modifiche messe da parte (tabelle `fork_set_aside` e `forks`, schema 19); PC vincente scrivibile; PC perdente in sola lettura con lo sdoppiamento registrato; riesame degli archivi già bloccati. Ricostruzione: checkpoint del ramo perdente scartati.

### Fase 2: il PC perdente si riallinea

Il PC perdente ricostruisce il catalogo dal canale seguendo la regola e lo sostituisce, come fa lo sblocco su un PC nuovo. La coda di operazioni non ancora inviate sta nel file del catalogo: prima di ricostruire GramVault chiede di annullarla.

Fatta il 12 dicembre 2026. Il riallineamento parte solo dal pulsante, mai da solo.

- **Cosa si vede.** Sopra l'elenco dei file compare una scheda: «Questa copia non è aggiornata. L'archivio su Telegram è cambiato mentre lavoravi qui. Riallinea questa copia per tornare a modificarlo.» Sotto, in grigio, le operazioni ancora in corso, contate per tipo («Verranno annullate 12 operazioni ancora in corso (8 caricamenti, 1 cartella nuova, 3 rinomine).»; il dettaglio solo con più tipi) e «Le modifiche non andranno perse, potrai ripeterle in un secondo momento.». Il pulsante è «Riallinea», o «Annulla N operazioni e riallinea» con la coda. Durante il riallineamento la scheda mostra la barra della ricostruzione (UI-03); alla fine un avviso dice quante modifiche fatte qui sono rimaste fuori.
- **Lo stato.** Lo snapshot del driver porta `fork`: assente se la copia non ha perso uno sdoppiamento, altrimenti le operazioni in coda per tipo (`upload`, `folder`, `rename`, `move`, `trash`, `other`), cioè quelle ancora senza un evento preparato.
- **Il comando.** `realign_vault { vault_id, queued }`: `queued` è il numero che la finestra ha mostrato, e una coda cambiata nel frattempo viene rifiutata (`queue_changed`); una copia che non ha perso viene rifiutata (`archive_not_behind`). Prima di chiudere il catalogo raccoglie le operazioni di questo PC che la ricostruzione lascerà fuori: quelle con un evento dallo sdoppiamento in poi (inviate sul ramo messo da parte) e quelle ancora in coda. Poi ricostruisce in un catalogo temporaneo, provando i propri checkpoint dal più recente (uno del ramo perdente viene scartato), registra nel catalogo nuovo le operazioni rimaste fuori (tabella `left_out`, schema 20, con intenzione ed evento) e lo sostituisce al vecchio, che resta tra le copie `before-restore`. Se qualcosa va storto prima della sostituzione, il driver riapre il catalogo che c'è sul disco.
- **Limiti noti.** Le copie di staging delle operazioni annullate restano nella cartella di staging dell'archivio; la fase 3 potrà riusarle per ripetere i caricamenti.
- **I checkpoint dopo il riallineamento** (12 dicembre). Il catalogo ricostruito registra il checkpoint da cui il ripristino è partito, letto dalla sua radice; vale anche per «Ricostruisci» e per lo sblocco di un archivio cifrato, che prima partivano senza nessun checkpoint registrato (un'altra ricostruzione rileggeva tutta la storia e «Verifica il catalogo» segnalava `history_start`). Il riallineamento tiene anche gli altri checkpoint completi del catalogo vecchio ancora sulla storia: quelli fino al checkpoint di partenza e quelli il cui hash coincide con l'evento applicato allo stesso numero. Quelli del ramo messo da parte restano fuori. Se dopo il riallineamento restano almeno 100 modifiche non coperte, il driver crea un checkpoint al primo momento tranquillo, anche sotto la frequenza scelta, finché non riesce; non lo fa con i checkpoint automatici spenti.

### Fase 3: le modifiche rimaste fuori

Dopo il riallineamento, una finestra elenca le modifiche di questo PC rimaste fuori, da rimettere nell'archivio come operazioni nuove:

- titolo «Due PC hanno scritto insieme», icona azzurra come le altre;
- riga «Seleziona tutto» con la spunta solo quando è spuntato tutto, e il conteggio delle righe selezionabili;
- elenco scorrevole; i file sotto la cartella in cui erano stati caricati, rientrati come in un albero: spuntare un file spunta la sua cartella, togliere la cartella toglie i suoi file;
- pulsanti «Lascia fuori» e «Applica (N)»; chiudendo, l'elenco resta in Trasferimenti per una settimana.

Casi particolari, scritti nella riga prima della conferma:

- le cartelle si riconoscono dall'identificativo, non dal nome: una cartella rinominata o spostata dall'altro PC riceve comunque il file («andrà in Ufficio, prima Lavoro»);
- cartella messa nel cestino dall'altro PC: la riga resta grigia con il motivo «la cartella è nel cestino» (deciso il 12 dicembre, vedi il blocco 3b);
- nome già occupato: un numero aggiunto («foto (2).png»), mai sostituzioni;
- stesso file rinominato in modo diverso dai due PC: riga senza spunta di partenza;
- elemento eliminato in modo definitivo dall'altro PC: riga grigia con il motivo.

Le modifiche con un evento già preparato (`sent = 1` in `left_out`) non hanno un trattamento a parte (deciso il 12 dicembre). Il loro evento ha un numero uguale o successivo allo sdoppiamento perso, quindi è agganciato al ramo messo da parte. O non è mai partito, o è sul canale ma la ricostruzione lo ha messo da parte (`fork_set_aside` ne conserva l'`operation_id`). Un messaggio partito più tardi dalla coda di TDLib arriva con un numero vecchio e la regola della fase 1 lo mette da parte. Per questo il controllo si fa sul catalogo ricostruito, che è il ramo buono letto dal canale, senza altre letture di rete: una riga sparisce dall'elenco solo se la sua operazione è tra gli eventi applicati, e in quel caso finisce un avviso nella traccia, perché non dovrebbe succedere. Tutte le altre righe sono normali, spuntate all'inizio e senza note.

Riusare i dati già sul canale invece di ricaricare il file non si fa: `left_out` non conserva i messaggi dei dati (deciso il 12 dicembre).

**Blocco 3a** (12 dicembre). Il comando `left_out` (lettura locale) elenca le modifiche rimaste fuori, dalla più vecchia, ognuna con cosa farebbe e se si può ripetere; quelle lasciate fuori da più di una settimana vengono dimenticate. Una rinomina o uno spostamento di un elemento creato da una modifica rimasta fuori si somma alla sua creazione (la cartella o il file rinasce con l'ultimo nome e posto). Ogni riga è:

- pronta, spuntata all'inizio;
- cambiata anche dall'altro PC (revisione diversa da quella attesa): offerta senza spunta;
- bloccata, grigia con il motivo: elemento non più nell'archivio, cartella nel cestino, file non più su questo PC, destinazione che non è una cartella, già così nell'archivio, eliminazione definitiva (mai ripetuta da qui).

`apply_left_out { vault_id, operations }` rifà le scelte nell'ordine originale come operazioni nuove, controllate sul catalogo di adesso. Una cartella rifatta riceve un nodo nuovo e i file che stavano sotto vanno in quella, accodati dopo di lei come in un'importazione di cartella; altrove un nome occupato riceve un numero («foto (2).png»). Le righe rifatte escono dall'elenco, quelle non riuscite restano con il motivo. La finestra si apre da sola dopo un riallineamento che ha lasciato fuori qualcosa, e da Trasferimenti: la sezione «Rimaste fuori» è una riga come le altre, con il numero di modifiche e la data fino a cui resta l'elenco, che si apre con un clic. Prova dal vivo del 12 dicembre su «GramVault prova ascolto»: «Applica (1)» ha rifatto la cartella «Da Windows 2», confermata sul canale, e l'elenco è rimasto vuoto.

**Blocco 3b** (12 dicembre).

- Le modifiche successive su un elemento rifatto qui (cestino, ripristino, nuova versione) e lo spostamento di un elemento esistente in una cartella rifatta qui vengono accodati con una dipendenza, come in un'importazione di cartella: ognuno aspetta l'ultima operazione sullo stesso elemento, e il cestino di una cartella rifatta aspetta anche le operazioni su quello che contiene. Le revisioni attese si calcolano in anticipo (1 alla creazione, +1 a ogni modifica dello stesso elemento). Nella finestra queste righe seguono la creazione (`requires`): spuntarle spunta la creazione, togliere la creazione le toglie, una creazione bloccata le blocca. Limite già presente: se l'operazione da cui dipendono fallisce, restano ferme in Trasferimenti finché non vengono annullate.
- Un caricamento il cui file non è più sul PC usa la copia di staging rimasta da prima (`<operazione>.ready`, solo archivi non cifrati e file in un pezzo): viene rinominata per la nuova operazione, che la usa senza copiarla di nuovo. Le copie delle modifiche rifatte, scadute dopo una settimana o già applicate vengono cancellate; prima restavano per sempre, perché dopo il riallineamento la pulizia dello staging non le riconosce più.
- Il file da rimettere in una cartella cestinata dall'altro PC resta una riga grigia. La catena ripristino della cartella, caricamento, cestino del file, cestino della cartella metterebbe il file nel cestino, ma non garantirebbe il ripristino insieme: «Ripristina» riporta il contenuto di una cartella solo con il job di cestino di questo PC, che per una cartella cestinata dall'altro PC qui non esiste.
**Prova dal vivo della fase 3 e del checkpoint** (13 dicembre, «GramVault prova ascolto», Windows e la VM con la 1.3). Su Windows, con il punto di arresto `event_frozen`, un file da 20 MB in caricamento e la cartella «Prova 3b»: l'evento della cartella è rimasto preparato e non inviato, il file in coda; poi il file è stato cancellato dal PC. La VM ha confermato «Dalla VM 5» sullo stesso numero (308). Al riavvio normale: scheda con «Annulla 1 operazione e riallinea», riallineamento di 308 modifiche in circa due minuti, finestra delle modifiche rimaste fuori aperta da sola con il file (normale, grazie alla copia di staging) e la cartella. «Applica (2)» ha rinominato la copia per il nuovo caricamento e rifatto la cartella: testa 310, nessuna operazione in sospeso, elenco vuoto. Il checkpoint automatico è stato creato al numero 308 due secondi dopo il riallineamento; «Verifica il catalogo» è in ordine e «Verifica il ripristino» è partito da quel checkpoint in 2 secondi. La scheda chiama queste operazioni «ancora in corso» (prima «non ancora partite», che non era vero per un caricamento i cui dati stavano già salendo). La catena di modifiche su un elemento rifatto (3b1) non si riproduce dal vivo con il punto di arresto ed è coperta dai test.

## Test

Due cataloghi e un canale simulato, come nella prova di STORAGE-01: la scrittura contemporanea, il PC vincente scrivibile e quello perdente in sola lettura; le modifiche successive del ramo perdente messe da parte; la ricostruzione da zero e da un checkpoint del ramo perdente; il riesame di un archivio bloccato dalla 1.3. Prova reale sul canale «GramVault prova conflitto», già sdoppiato.
