# Integrazione con Esplora file di Windows: studio di fattibilità

Studio per #52, del 4 dicembre 2026. Obiettivo: l'archivio compare in Esplora file come una cartella sincronizzata, alla OneDrive. I file sono segnaposto che si scaricano da Telegram quando li apri, e quello che fai in Esplora file (copiare, rinominare, spostare, eliminare, modificare) diventa un'operazione dell'archivio.

**Esito: fattibile**, senza driver propri e senza cambiare il formato del canale. Lo spike del 4 dicembre (sezione 5) ha confermato i due punti che documentazione e fonti non chiudevano.

## 1. Come funziona la Cloud Files API

Windows (10 1709 e successivi) ha già il driver `cldflt.sys`. Un'app normale:

1. registra una cartella come *sync root* (`CfRegisterSyncRoot`, oppure `StorageProviderSyncRootManager.Register`, che crea anche la voce nel riquadro di navigazione di Esplora file) e si collega con `CfConnectSyncRoot` passando le sue callback;
2. crea i *segnaposto*: file e cartelle con nome, dimensione e date, ma senza contenuto;
3. quando qualcuno apre un segnaposto, il driver chiama la callback `FETCH_DATA` e l'app consegna i byte con `CfExecute` (`TRANSFER_DATA`);
4. per rinomine ed eliminazioni il driver chiama `NOTIFY_RENAME` e `NOTIFY_DELETE` prima che avvengano, e l'app può rifiutarle; `NOTIFY_FILE_CLOSE_COMPLETION` segnala la chiusura di un file, da cui si capisce se è stato modificato;
5. le icone di stato (nuvola, spunta, sincronizzazione), "Libera spazio" e "Mantieni sempre su questo dispositivo" le gestisce Windows.

I file nuovi copiati nella cartella non sono segnaposto: l'app li scopre osservando la cartella e, dopo il caricamento, li converte (`CfConvertToPlaceholder`).

## 2. Cosa c'è già in GramVault

| Serve | In GramVault |
| --- | --- |
| Albero di cartelle e file con dimensioni e date | catalogo locale, già paginato e veloce con 100.000 file |
| Scaricare e verificare un file | download verificato con SHA-256 e cache da 1 GB |
| Caricare un file nuovo | upload con deduplicazione, coda che sopravvive ai riavvii |
| Rinominare, spostare, cestinare | operazioni dell'archivio, con controllo dei conflitti di nome e dei cicli |
| File modificato | mutazione `FileVersionAdd` del protocollo v1 |
| Nomi non ammessi da Windows | adattamento già fatto per l'export |
| Un solo PC che scrive | blocco del writer: su un archivio in sola lettura la cartella resta in sola lettura |

**Nessuna modifica al protocollo.** Esplora file diventa un altro modo di chiedere le stesse operazioni della finestra.

## 3. Le scelte di progetto

- **Scaricare tutto, verificare, poi consegnare.** GramVault non consegna mai byte non verificati. Su `FETCH_DATA` scarica il file intero con TDLib, ne controlla lo SHA-256 e lo trasferisce a blocchi con `CfExecute`. Il driver annulla una richiesta dopo 60 secondi senza notizie, un limite fisso e non configurabile; `CfReportProviderProgress`, chiamato durante il download, lo azzera. Così funzionano anche i file da 2 GB. Non si può però iniziare a vedere un video prima che sia scaricato tutto.
- **Elimina significa cestino.** Un file eliminato in Esplora file va nel cestino dell'archivio, mai cancellato da Telegram.
- **Conflitti quasi assenti.** Un archivio ha un solo PC che scrive, quindi non ci sono modifiche concorrenti da riconciliare. Restano i casi locali: un file modificato prima che Telegram confermi la versione precedente (si accoda la nuova versione) e i nomi già esistenti (si rifiuta come fa la finestra).
- **GramVault deve restare acceso.** Senza il processo, i file già scaricati si aprono, quelli solo nella nuvola no. Deciso il 4 dicembre: icona nell'area di notifica; la X chiude la finestra ma GramVault resta acceso, e si esce con "Esci" dal menu dell'icona. **Niente avvio con Windows:** dopo un riavvio del PC, finché GramVault non viene riaperto, si aprono solo i file già scaricati. La guida lo deve dire chiaramente.
- **Rust.** Le chiamate sono poche. Un sottile strato proprio sul crate `windows` (funzionalità `Win32_Storage_CloudFilters`) è più sicuro dei crate esistenti: `cloud-filter` (0.0.x) si dichiara sperimentale e non pronto per la produzione, `wincs` è il progetto da cui deriva.
- **Una cartella per archivio, raggruppate sotto una voce GramVault** (soluzione A, decisa il 4 dicembre): ogni archivio è una sync root a sé, per esempio `%USERPROFILE%\GramVault\<nome archivio>` su NTFS, con `ShowSiblingsAsGroup`. Nel riquadro di navigazione compare "GramVault" accanto a OneDrive, con gli archivi sotto. Per questo GramVault deve servire i file di tutti gli archivi insieme, non solo di quello aperto nella finestra: i cataloghi sono già locali, uno per archivio, e la stessa sessione Telegram scarica da tutti i canali dell'account. È il cambiamento più grande nel cuore dell'app, nella fase 1.
- **Un pacchetto MSIX sparso accanto all'MSI,** con l'estensione `windows.cloudFiles`, per avere la voce nel riquadro. L'MSI resta il programma di installazione; il pacchetto sparso si installa insieme e va firmato (#70).
- **Codice:** su `dev`, in un modulo compilato solo su Windows e con l'integrazione spenta finché non è pronta; la parte che decide cosa mostrare e come tradurre le azioni in operazioni dell'archivio sta nel cuore condiviso, così un domani Linux richiede solo un altro adattatore.
- **Solo Windows.** Su Linux non c'è un equivalente con segnaposto e icone di stato. Possibile più avanti FUSE (una cartella montata, file scaricati alla lettura), che però non funziona dentro il Flatpak; oppure KIO e GVfs, uno per desktop. Da valutare in una issue a parte, dopo la versione Windows.

## 4. Rischi

| Rischio | Peso | Come si gestisce |
| --- | --- | --- |
| Registrazione senza pacchetto MSIX: GramVault è un MSI, senza *package identity* | risolto | lo spike l'ha fatto da un eseguibile qualsiasi, senza permessi di amministratore (sezione 5) |
| La voce nel riquadro di navigazione | risolto | serve l'identità di un pacchetto MSIX "sparso" con l'estensione `windows.cloudFiles` (sezione 5, secondo spike). Il pacchetto va firmato con un certificato attendibile: per la distribuzione torna in gioco la firma del codice (#70) |
| Firma del pacchetto sparso | alto per la distribuzione | senza un certificato di cui Windows si fida, il pacchetto non si installa. Prima della fase 1 va deciso come firmarlo: Certum Open Source, SignPath o un'alternativa (#70). Senza voce nel riquadro la funzione resta usabile dal percorso della cartella |
| Pulizia alla disinstallazione: senza pacchetto, la registrazione della sync root va rimossa da noi | medio | azione dell'MSI alla disinstallazione, più un comando nelle Impostazioni |
| Callback concorrenti di Esplora file (anteprime, miniature, indicizzazione) che chiedono molti file insieme | medio | richieste dello stesso file unite (il download le unisce già), coda dei trasferimenti con limiti, nessun download per le sole miniature finché non serve |
| Programmi che aprono e salvano spesso (Office, editor) | medio | raggruppare le modifiche: una nuova versione solo dopo la chiusura del file e qualche secondo di calma |
| File oltre 2.000 MiB copiati nella cartella | basso | rifiutati con una notifica, come nella finestra |
| Crate Rust immaturi | basso | strato proprio su `windows` |

## 5. Spike del 4 dicembre: risultati

Un programma di prova separato (Rust, crate `windows` 0.101, circa 200 righe), su Windows 11 con contenuto sintetico: niente Telegram, niente archivio vero.

1. **Registrazione senza pacchetto: riuscita.** `StorageProviderSyncRootManager.Register` da un eseguibile normale, senza MSIX e senza permessi di amministratore, ha creato la sync root e la voce del riquadro di navigazione nel registro (`SyncRootManager` e `Desktop\NameSpace`, con nome, icona e `System.IsPinnedToNamespaceTree = 1`). Il segnaposto da 1,5 GB compare in Esplora file con l'icona della nuvola, senza occupare spazio. La voce nel riquadro di navigazione però non è comparsa: né nelle finestre aperte dopo, né dopo `SHChangeNotify`, né dopo un riavvio di Esplora file col programma collegato. L'ha risolto il pacchetto sparso del secondo spike (punto 4).
2. **Idratazione oltre 60 secondi: riuscita.** Aprire il segnaposto ha chiamato `FETCH_DATA` per l'intero file. Lo spike ha simulato un download di 90 secondi chiamando `CfReportProviderProgress` ogni 5 secondi, poi ha consegnato 1,5 GB a blocchi da 4 MB con `CfExecute`. La lettura è finita in 92 secondi con il contenuto identico byte per byte, e il file è diventato locale.
3. **Controllo senza avanzamento.** Stessa prova senza `CfReportProviderProgress`: a 60 secondi Windows ha annullato la richiesta e ne ha mandata una nuova. Con un download vero il lavoro ripartirebbe da capo a ogni annullamento: la segnalazione dell'avanzamento è necessaria, e basta ogni 5 secondi.

Le chiamate sono poche e la libreria `windows` le espone tutte: lo strato proprio su `windows` resta la scelta giusta.

### Secondo spike, stesso giorno: voce nel riquadro e più archivi

4. **Pacchetto sparso.** Un pacchetto MSIX con solo il manifest (identità, `uap10:AllowExternalContent`, l'applicazione che punta all'eseguibile esterno e l'estensione `desktop3:Extension Category="windows.cloudFiles"`), firmato con un certificato di prova messo tra le Persone attendibili e installato con `Add-AppxPackage -ExternalLocation`. L'eseguibile resta fuori dal pacchetto, con un manifest affiancato che lo collega al pacchetto (`<msix publisher packageName applicationId>`). Registrata così, la cartella **compare nel riquadro di navigazione** sopra "Questo PC", con l'icona, subito e senza riavviare Esplora file.
5. **Più archivi raggruppati (soluzione A).** Due cartelle registrate dallo stesso programma con `ShowSiblingsAsGroup = true`: nel riquadro una sola voce del programma, e sotto un nodo per archivio ("Archivio A", "Archivio B"); la barra dell'indirizzo mostra "GramVaultSpike › Archivio A". È lo stesso schema di OneDrive con più account. Il nome della voce principale viene dal nome del programma nell'identificativo della sync root, quindi in GramVault sarà "GramVault".

Alla fine sono stati tolti registrazioni, pacchetto, certificato e cartelle di prova.

## 6. Fasi e stima

| Fase | Cosa | Stima |
| --- | --- | --- |
| 0. Spike | i due punti della sezione 5 | fatto il 4 dicembre |
| 1. Sola lettura | il cuore che serve più archivi insieme, una cartella per archivio raggruppate sotto GramVault, pacchetto sparso, segnaposto dal catalogo e aggiornati quando cambia, idratazione verificata, Libera spazio e Mantieni sul dispositivo collegati alla cache | 1-2 settimane |
| 2. Scrittura | file nuovi caricati, rinomina, spostamento, cestino, nuove versioni, rifiuti con notifica | 1-2 settimane |
| 3. In sottofondo | icona nell'area di notifica, la X che lascia GramVault acceso, pulizia alla disinstallazione, impostazione per attivare l'integrazione (niente avvio con Windows) | 2-3 giorni |
| 4. Verifiche | test con un Telegram finto per callback e notifiche, prova sul canale di prova, documentazione | 2-3 giorni |

In tutto circa un mese e mezzo di lavoro, più la decisione sulla firma (#70) prima di distribuire il pacchetto sparso. Ogni fase si può rilasciare da sola: già la fase 1 dà la cartella in Esplora file con i file che si aprono al bisogno.

## 7. Progetto della fase 1 (sola lettura)

Iniziata il 4 dicembre 2026.

| Parte | Dove | Cosa fa |
| --- | --- | --- |
| Albero e contenuto in sola lettura | `crates/catalog`, `CatalogReader` | `tree(vault)`: tutti i nodi attivi di un archivio con genitore, nome, tipo, dimensione, data e revisione, in una sola lettura; `node_content(vault, node)`: dimensione, SHA-256 e copie nel canale. Funziona su qualsiasi archivio locale, senza blocco del writer |
| Elenco degli archivi | `crates/app`, modulo `mirror` | gli archivi locali dell'account collegato, con il nome del canale. Il nome arriva da Telegram e resta salvato in locale, così la cartella ha il nome giusto anche offline |
| Differenze tra due alberi | `mirror` | da due istantanee dello stesso archivio: aggiunti, tolti, rinominati, spostati, con contenuto nuovo. L'adattatore aggiorna solo i segnaposto che cambiano |
| Idratazione | `mirror` e driver | coda di richieste (archivio, file). Il driver, che possiede la sessione Telegram, legge il contenuto dal catalogo in sola lettura, scarica la prima copia disponibile in una cartella di lavoro dell'account, controlla dimensione e SHA-256 e risponde con il percorso del file verificato, oppure con un errore. Durante il download manda l'avanzamento, che l'adattatore inoltra a Windows ogni 5 secondi |
| Adattatore Windows | `apps/desktop`, solo Windows | una sync root per archivio in `%USERPROFILE%\GramVault\<nome>`, raggruppate; segnaposto dall'albero, aggiornati quando il catalogo cambia; `FETCH_DATA` verso la coda e trasferimento a blocchi; nella fase 1 rifiuta rinomine ed eliminazioni (sola lettura). Spento di serie, con un'impostazione per accenderlo |

Scelte:

- **Niente cache doppia.** Il file idratato diventa la copia locale nel segnaposto: non passa anche dalla cache da 1 GB dell'app, e il file di lavoro si cancella dopo il trasferimento. "Libera spazio" di Windows lo riporta a segnaposto.
- **Solo l'account collegato.** Gli archivi di un altro account Telegram sullo stesso PC non si possono scaricare senza la sua sessione: per loro niente cartella.
- **Copie mancanti.** Per l'archivio aperto nella finestra si segnano come oggi; per gli altri, letti in sola lettura, l'errore arriva a Esplora file senza cambiare il catalogo, e la segnatura avviene alla prossima apertura dell'archivio.
- **Senza firma, per lo sviluppo:** la sync root si registra anche senza pacchetto sparso, solo senza voce nel riquadro di navigazione. Il pacchetto sparso arriva quando si decide la firma (#70).

Stato al 4 dicembre: albero, differenze, coda delle idratazioni, adattatore e interruttore nelle Impostazioni ("Show in File Explorer", spento di serie, ricordato tra un avvio e l'altro) fatti. Provato sulla build Windows con l'archivio di prova: quattro archivi con catalogo locale diventano quattro cartelle in `%USERPROFILE%\GramVault` con i nomi dei canali, l'albero completo come segnaposto (nomi con accenti compresi), e aprire un file lo scarica dal canale, lo verifica e lo consegna (1 KB in 1,5 s, 14,9 MB in 3 s). Provati anche: rinomine ed eliminazioni fatte da Esplora file rifiutate con "Accesso negato al file cloud" (il file resta; Esplora file lascia a metà la barra di "Spostamento nel Cestino", com'è normale per una cartella cloud che rifiuta); un file rinominato nella finestra di GramVault rinominato anche nella cartella entro pochi secondi, e di nuovo al ritorno al nome originale; l'app che si chiude in un attimo con le cartelle accese (un primo blocco in uscita, sulla disconnessione delle cartelle, è stato corretto). Resta per la fase 1 la documentazione nella guida, da scrivere quando la funzione sarà pronta per gli utenti.

## 8. Fase 2 (scrittura)

Fatta il 5 dicembre 2026. Le modifiche fatte nella cartella valgono solo per l'archivio aperto nella finestra, e solo se è scrivibile: negli altri restano rifiutate come nella fase 1.

| Parte | Dove | Cosa fa |
| --- | --- | --- |
| Rinomina, spostamento, cestino | `mirror::decide`, `mirror::EditQueue`, callback `NOTIFY_RENAME` e `NOTIFY_DELETE` | Il percorso di arrivo, confrontato con l'ultimo albero dell'archivio, diventa `Rename`, `Move` o `Trash`. Uscire dalla cartella (nel Cestino di Windows o altrove) vuol dire cestino in GramVault, da cui si può ripristinare. Rinominare e spostare insieme si rifiuta, perché nell'archivio sarebbero due passi. Le raffiche, come una cartella cancellata file per file o più file spostati insieme, si aspettano 0,8 s e diventano pochi comandi: un file dentro una cartella cestinata insieme a lei non si cestina a parte |
| File e cartelle nuovi | `mirror::Watch` e scansione dell'adattatore | Un file o una cartella che non è un segnaposto e non è nel catalogo si carica quando è uguale in due controlli di fila (5 s) e nessun programma lo tiene aperto in scrittura, come se fosse stato trascinato sulla finestra (`ImportPaths`). Una cartella nuova si carica intera. I file temporanei (`~$…`, `.tmp`, `.crdownload` e simili) e quelli nascosti o di sistema restano fuori |
| File modificati | comando `UploadVersion`, `AddFileVersion` | Un segnaposto scritto (non più "in sync"), o un file messo da un programma al posto del segnaposto, si carica come nuova versione dello stesso nodo, che tiene nome e posto. Il segnaposto si carica da una copia in `accounts/<id>/mirror-uploads`, tenuta una settimana perché l'upload la legge più tardi |
| Ritorno a segnaposto | `reconcile` e `apply` | Quando il catalogo ha l'elemento appena caricato, il file locale che contiene esattamente quei byte (dimensione e SHA-256 dal catalogo) diventa il suo segnaposto, già in sync, senza riscaricarlo |
| Comandi rifiutati | ricontrollo dopo ogni modifica | Dopo 3 s e a driver fermo, la cartella si confronta di nuovo con il catalogo: una modifica che GramVault ha rifiutato torna com'era. L'errore compare nella finestra come per gli altri comandi |

Scelte:

- **Salvataggio attraverso un file temporaneo.** Programmi come Word salvano rinominando l'originale con un nome temporaneo, scrivendo il nuovo file e cancellando il vecchio. Le rinomine verso o da un nome temporaneo, e la cancellazione di un file con nome temporaneo, non cambiano l'archivio. Il file salvato si carica come nuova versione quando è stabile e chiuso.
- **Le modifiche locali non si perdono.** Un segnaposto cambiato in locale o un file dell'utente non si cancellano mai, nemmeno se il catalogo ha nel frattempo un contenuto diverso: si caricano al controllo successivo.
- **Vince l'ultimo caricamento.** Se lo stesso file cambia su un altro PC e qui, la versione caricata per ultima diventa quella corrente; le precedenti restano nella cronologia delle versioni.
- **Reparse point.** Lo staging degli upload rifiutava tutti i reparse point, anche nelle cartelle sopra il file, e quindi qualsiasi file nella cartella cloud. Ora rifiuta solo i link e le junction (i reparse point che rimandano a un altro percorso, come fa `std` di Rust); un segnaposto si apre senza `FILE_FLAG_OPEN_REPARSE_POINT`, così Windows dà i byte veri. Questo permette anche di caricare file da cartelle OneDrive. I test reali sulle junction passano ancora.

Provato il 5 dicembre sulla build Windows con l'archivio di prova, su un file di testo creato per il test: copiato nella cartella, caricato e diventato segnaposto; rinominato; spostato in una sottocartella; modificato e caricato come nuova versione (47 B → 86 B); mandato nel Cestino di Windows e finito nel cestino di GramVault. Ogni passo è comparso nella finestra entro pochi secondi, confermato sul canale e una sola volta. Non provato: il rifiuto negli archivi non aperti, perché sul PC di prova gli altri archivi sono vuoti (il percorso è lo stesso della fase 1, provata).

### Quale versione contiene un segnaposto (#119)

Prima si confrontava solo la dimensione: un file scaricato poteva restare vecchio se la versione nuova era grande uguale. Ora (`explorer/placeholder.rs`):

- **L'identità dice la versione.** 56 byte: archivio, nodo, versione e dimensione; 32 per le cartelle e per i file di GramVault 1.8 e precedenti. `FETCH_DATA` consegna la versione scritta lì, quindi identità e contenuto vanno sempre d'accordo.
- **Sostituzione.** Con il file aperto in esclusiva si controlla che nessuno ci abbia scritto, si elimina e si ricrea come segnaposto della versione nuova. Aggiornarlo sul posto (`CfUpdatePlaceholder`) non va bene se cambia la dimensione: Windows continua a chiedere i byte di prima e il file non si apre. «Mantieni sempre su questo dispositivo» si conserva e il file si riscarica.
- **Rinominare non è modificare.** Windows toglie il segno «sincronizzato» anche a un file solo rinominato o spostato; `ModifiedDataSize` a zero e dimensione uguale dicono che nessuno ci ha scritto. Prima un file solo online, se rinominato, veniva scaricato per confrontarlo.
- **Chi aspetta.** Un file aperto, rinominato da poco o da leggere resta in una lista e si ritenta a ogni giro (5 s). I segnaposto della 1.8 già scaricati si leggono una volta sola, per scoprire la versione; quelli solo online non si scaricano mai per questo.
- **Gli spostamenti non sovrascrivono** un file già presente alla destinazione, e **le eliminazioni** nell'archivio non cancellano ciò che è stato scritto o aggiunto sul PC: quei file restano nella cartella, non caricati.

I test usano una vera cartella Cloud Files temporanea (`cargo test -p gramvault-desktop --features desktop-ui explorer::`).

## 9. Voce nel riquadro di navigazione: firma autoprodotta

Decisa il 5 dicembre 2026 (soluzione B). Niente certificato a pagamento: il pacchetto sparso è firmato con un certificato del progetto, e chi vuole la voce nel riquadro di navigazione si fida di quel certificato sul proprio PC. Prima con uno script accanto all'eseguibile; dallo stesso giorno con un interruttore nelle Impostazioni («Show in the navigation pane», solo su Windows), che fa gli stessi due passi con una richiesta UAC e non ha i problemi dei criteri di esecuzione di PowerShell. Come si costruisce, firma e installa: [BUILD_WINDOWS](BUILD_WINDOWS.md#il-pacchetto-di-esplora-file).

- L'identità è `GramVault.FileExplorer`, editore `CN=GramVault`, applicazione `GramVault`. Sono uguali nel manifest del pacchetto e nell'elemento `msix` del manifest incorporato in `gramvault.exe`.
- Le scritture del pacchetto su file e registro non vengono virtualizzate (`desktop6:FileSystemWriteVirtualization` e `RegistryWriteVirtualization` disattivati): i dati restano dove GramVault li tiene senza pacchetto.
- Gli archivi registrati dopo l'installazione del pacchetto compaiono sotto la voce GramVault al successivo avvio dell'app.

Provato il 5 dicembre sulla build Windows con un certificato usa e getta. L'eseguibile con l'elemento `msix` parte normalmente senza pacchetto. Dopo l'installazione del pacchetto (una richiesta UAC) e un riavvio di GramVault, nel riquadro di navigazione compare «GramVault», sopra «Questo PC», con i quattro archivi sotto. Dentro le cartelle, nuvole e spunte come prima. La cartella WebView in `%LOCALAPPDATA%` continua a essere scritta: nessuna virtualizzazione.

Problema noto: nella vista della voce GramVault, le cartelle degli archivi mostrano l'icona «sincronizzazione in attesa». Windows dà loro lo stato «in attesa» (10) anche con la cartella radice in sync e il provider dichiarato inattivo (`CfUpdateSyncProviderStatus` con `CF_PROVIDER_STATUS_IDLE`). È solo un'icona: i file all'interno hanno lo stato giusto.

Con il pacchetto installato, Windows raggruppa la finestra sotto il pacchetto e ne prende il logo per la barra delle applicazioni. Primi tentativi: con il logo solo dentro il pacchetto l'icona era un quadrato grigio, perché con `AllowExternalContent` Windows cerca i loghi accanto all'eseguibile; con i loghi lì, compariva su una piastra del colore d'accento; dare all'app un proprio identificativo per la barra (`SetCurrentProcessExplicitAppUserModelID`) non è servito. Soluzione: accanto all'eseguibile, nella cartella `Assets`, le varianti del logo per dimensione e «senza piastra», con il loro indice `resources.pri`. La barra mostra il logo di GramVault senza piastra.

Togliere il pacchetto mentre GramVault gira con la sua identità chiude GramVault: è successo nella prova, a metà dell'operazione. La rimozione rimandata di Windows (`DeferRemovalWhenPackagesAreInUse`) non è avvenuta alla chiusura. Ora un processo nascosto aspetta che GramVault si chiuda e poi toglie il pacchetto; il certificato si toglie prima, con l'app ancora aperta. Riaccendere l'opzione prima di chiudere annulla quel processo.

## 10. Fase 3: GramVault in sottofondo

Iniziata il 5 dicembre 2026, solo Windows ([apps/desktop/src/background.rs](../apps/desktop/src/background.rs)).

- **Icona nell'area di notifica** per tutto il tempo in cui GramVault è attivo. Clic sinistro: riapre la finestra. Clic destro: menu con «Open GramVault» e «Quit GramVault» («Apri GramVault», «Chiudi GramVault»; non «Esci», che sembrava la disconnessione), nella lingua della finestra. «Quit» passa dalla stessa uscita della X: ferma le cartelle e chiude la sessione Telegram.
- **La X** nasconde la finestra solo quando «Show in File Explorer» è acceso, perché solo allora serve che GramVault resti attivo; altrimenti chiude come prima. Deciso con l'utente il 5 dicembre.
- **Secondo avvio:** se GramVault è già attivo sulla stessa cartella dati, il nuovo avvio lo segnala con un evento di Windows (uno per cartella dati) e si chiude; quello attivo riporta avanti la propria finestra. È l'app stessa a mostrare la finestra, così torna intatta.
- **`gramvault.exe --quit`** (12 dicembre): chiede al GramVault attivo sulla stessa cartella dati di uscire, con un secondo evento di Windows accanto a quello del secondo avvio. L'uscita è la stessa di «Quit GramVault»: ferma le cartelle e chiude la sessione Telegram conservandola. Il comando non apre finestre e aspetta che il processo sia finito; il codice di uscita vale 0 se GramVault si è chiuso, 2 se non era attivo, 3 se è ancora attivo dopo l'attesa (20 secondi). Serve agli script e alle ricompilazioni, quando la X nasconde soltanto la finestra.
- **Niente avvio con Windows**, come deciso.

Provato il 5 dicembre sulla build Windows: l'icona compare; la X nasconde la finestra con GramVault attivo; il clic sull'icona la riporta; un secondo avvio con la finestra nascosta la riporta senza un secondo processo; «Quit GramVault» chiude, e GramVault riparte senza errori. **Pulizia alla disinstallazione** ([apps/desktop/installer/uninstall-cleanup.wxs](../apps/desktop/installer/uninstall-cleanup.wxs)): prima di togliere i file, l'MSI avvia `gramvault.exe --uninstall-cleanup` come l'utente che disinstalla, che toglie le cartelle registrate in Esplora file e il pacchetto, e, come amministratore, un comando di Windows PowerShell che toglie il certificato di `GramVault-Explorer.cer`. Solo alla disinstallazione completa, non a un aggiornamento; un errore non blocca la disinstallazione. La cartella `%USERPROFILE%\GramVault` resta, perché può contenere file non ancora caricati. Pulisce solo l'utente che disinstalla. Le due azioni sono nell'MSI prima di `RemoveFiles` (sequenze 3498 e 3499).

Provato il 5 dicembre con l'MSI costruito in locale, installato sopra la 0.1.0 e poi disinstallato. Prima prova: cartelle registrate (anche quelle della build di sviluppo), voci nel riquadro e pacchetto tolti, la cartella dell'utente rimasta; il certificato no, perché `gramvault.exe --uninstall-cleanup-machine`, lanciato dall'account di sistema, non partiva (errore 1721). Seconda prova, con il comando di PowerShell al suo posto: tolto anche il certificato. È rimasta nel registro dell'utente una chiave del riquadro di navigazione per un archivio, che Esplora file non mostra; e la cartella vuota `Program Files\GramVault`, probabilmente dall'installazione 0.1.0. Lasciate così, di proposito.

Resta una notifica alla prima chiusura con la X, che richiede un plugin di Tauri in più.

## Fonti

- Microsoft Learn: [StorageProviderSyncRootManager](https://learn.microsoft.com/en-us/uwp/api/windows.storage.provider.storageprovidersyncrootmanager), [CfReportProviderProgress](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfreportproviderprogress) (azzera i 60 secondi di `FETCH_DATA`), [CF_CALLBACK_PARAMETERS](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/ns-cfapi-cf_callback_parameters), [Cloud File API FAQ](https://learn.microsoft.com/en-au/answers/questions/2288103/cloud-file-api-faq) (timeout non configurabile, trasferimento a blocchi)
- [Windows Developer Blog: identità per le app Win32 non pacchettizzate](https://blogs.windows.com/windowsdeveloper/2019/10/29/identity-registration-and-activation-of-non-packaged-win32-apps/)
- [unidrive-windows #38](https://github.com/gkrost/unidrive-windows/issues/38) (registrazione senza identità) e [#30](https://github.com/gkrost/unidrive-windows/issues/30) (download oltre i 60 secondi)
- [Nextcloud desktop, cfapiwrapper.cpp](https://github.com/nextcloud/desktop/blob/6e41875fe1eb486813fb715c83aeaf59f5367d5d/src/libsync/vfs/cfapi/cfapiwrapper.cpp) (avanzamento durante il trasferimento)
- [cloud-filter](https://docs.rs/cloud-filter) e [wincs](https://github.com/ok-nick/wincs) (crate Rust)
- [homebase-id/filesync #47](https://github.com/homebase-id/filesync/pull/47) (la dichiarazione `windows.cloudFiles` fa comparire la voce nel riquadro)
- [StorageProviderSyncRootInfo](https://learn.microsoft.com/en-us/uwp/api/windows.storage.provider.storageprovidersyncrootinfo) (`ShowSiblingsAsGroup`) e [Integrate a cloud storage provider](https://learn.microsoft.com/en-us/windows/win32/shell/integrate-cloud-storage)
