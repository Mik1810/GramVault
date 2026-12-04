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
- **Una cartella per archivio,** per esempio `%USERPROFILE%\GramVault\<nome archivio>`, su NTFS.
- **Solo Windows.** Su Linux non c'è un equivalente con le stesse garanzie; eventualmente FUSE, in un lavoro a parte.

## 4. Rischi

| Rischio | Peso | Come si gestisce |
| --- | --- | --- |
| Registrazione senza pacchetto MSIX: GramVault è un MSI, senza *package identity* | risolto | lo spike l'ha fatto da un eseguibile qualsiasi, senza permessi di amministratore (sezione 5) |
| La voce nel riquadro di navigazione non compare | medio | nello spike è registrata correttamente ma non appare, nemmeno dopo il riavvio di Esplora file e col programma collegato. Da capire nella fase 1: probabilmente serve l'identità di un pacchetto MSIX "sparso" accanto all'MSI, o manca un dettaglio della registrazione. Non blocca: la cartella funziona, si apre dal percorso e si fissa in Accesso rapido |
| Pulizia alla disinstallazione: senza pacchetto, la registrazione della sync root va rimossa da noi | medio | azione dell'MSI alla disinstallazione, più un comando nelle Impostazioni |
| Callback concorrenti di Esplora file (anteprime, miniature, indicizzazione) che chiedono molti file insieme | medio | richieste dello stesso file unite (il download le unisce già), coda dei trasferimenti con limiti, nessun download per le sole miniature finché non serve |
| Programmi che aprono e salvano spesso (Office, editor) | medio | raggruppare le modifiche: una nuova versione solo dopo la chiusura del file e qualche secondo di calma |
| File oltre 2.000 MiB copiati nella cartella | basso | rifiutati con una notifica, come nella finestra |
| Crate Rust immaturi | basso | strato proprio su `windows` |

## 5. Spike del 4 dicembre: risultati

Un programma di prova separato (Rust, crate `windows` 0.101, circa 200 righe), su Windows 11 con contenuto sintetico: niente Telegram, niente archivio vero.

1. **Registrazione senza pacchetto: riuscita.** `StorageProviderSyncRootManager.Register` da un eseguibile normale, senza MSIX e senza permessi di amministratore, ha creato la sync root e la voce del riquadro di navigazione nel registro (`SyncRootManager` e `Desktop\NameSpace`, con nome, icona e `System.IsPinnedToNamespaceTree = 1`). Il segnaposto da 1,5 GB compare in Esplora file con l'icona della nuvola, senza occupare spazio. La voce nel riquadro di navigazione però non è comparsa: né nelle finestre aperte dopo, né dopo `SHChangeNotify`, né dopo un riavvio di Esplora file col programma collegato. Resta un punto aperto (sezione 4).
2. **Idratazione oltre 60 secondi: riuscita.** Aprire il segnaposto ha chiamato `FETCH_DATA` per l'intero file. Lo spike ha simulato un download di 90 secondi chiamando `CfReportProviderProgress` ogni 5 secondi, poi ha consegnato 1,5 GB a blocchi da 4 MB con `CfExecute`. La lettura è finita in 92 secondi con il contenuto identico byte per byte, e il file è diventato locale.
3. **Controllo senza avanzamento.** Stessa prova senza `CfReportProviderProgress`: a 60 secondi Windows ha annullato la richiesta e ne ha mandata una nuova. Con un download vero il lavoro ripartirebbe da capo a ogni annullamento: la segnalazione dell'avanzamento è necessaria, e basta ogni 5 secondi.

Le chiamate sono poche e la libreria `windows` le espone tutte: lo strato proprio su `windows` resta la scelta giusta.

## 6. Fasi e stima

| Fase | Cosa | Stima |
| --- | --- | --- |
| 0. Spike | i due punti della sezione 5 | fatto il 4 dicembre |
| 1. Sola lettura | cartella registrata, segnaposto dal catalogo e aggiornati quando cambia, idratazione verificata, Libera spazio e Mantieni sul dispositivo collegati alla cache | circa 1 settimana |
| 2. Scrittura | file nuovi caricati, rinomina, spostamento, cestino, nuove versioni, rifiuti con notifica | 1-2 settimane |
| 3. In sottofondo | icona nell'area di notifica, la X che lascia GramVault acceso, pulizia alla disinstallazione, impostazione per attivare l'integrazione (niente avvio con Windows) | 2-3 giorni |
| 4. Verifiche | test con un Telegram finto per callback e notifiche, prova sul canale di prova, documentazione | 2-3 giorni |

In tutto circa un mese di lavoro. Ogni fase si può rilasciare da sola: già la fase 1 dà la cartella in Esplora file con i file che si aprono al bisogno.

## Fonti

- Microsoft Learn: [StorageProviderSyncRootManager](https://learn.microsoft.com/en-us/uwp/api/windows.storage.provider.storageprovidersyncrootmanager), [CfReportProviderProgress](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/nf-cfapi-cfreportproviderprogress) (azzera i 60 secondi di `FETCH_DATA`), [CF_CALLBACK_PARAMETERS](https://learn.microsoft.com/en-us/windows/win32/api/cfapi/ns-cfapi-cf_callback_parameters), [Cloud File API FAQ](https://learn.microsoft.com/en-au/answers/questions/2288103/cloud-file-api-faq) (timeout non configurabile, trasferimento a blocchi)
- [Windows Developer Blog: identità per le app Win32 non pacchettizzate](https://blogs.windows.com/windowsdeveloper/2019/10/29/identity-registration-and-activation-of-non-packaged-win32-apps/)
- [unidrive-windows #38](https://github.com/gkrost/unidrive-windows/issues/38) (registrazione senza identità) e [#30](https://github.com/gkrost/unidrive-windows/issues/30) (download oltre i 60 secondi)
- [Nextcloud desktop, cfapiwrapper.cpp](https://github.com/nextcloud/desktop/blob/6e41875fe1eb486813fb715c83aeaf59f5367d5d/src/libsync/vfs/cfapi/cfapiwrapper.cpp) (avanzamento durante il trasferimento)
- [cloud-filter](https://docs.rs/cloud-filter) e [wincs](https://github.com/ok-nick/wincs) (crate Rust)
