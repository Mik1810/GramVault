# GramVault

**Un file explorer per i tuoi file su Telegram.**

GramVault è un'applicazione desktop per Windows che trasforma un canale Telegram privato in un archivio ordinato. Ci sono cartelle, ricerca, cestino e ripristino, e si naviga come nell'Esplora file. I tuoi file restano su Telegram; GramVault aggiunge l'organizzazione che lì non c'è.

> **Stato:** in sviluppo, non ancora utilizzabile. Non esiste ancora una versione da scaricare: questa pagina descrive cosa farà la prima release e a che punto siamo.

---

## L'idea

Telegram permette di inviare documenti a un canale privato e di ritrovarli da qualsiasi dispositivo. Molti lo usano già come magazzino personale per PDF, foto, archivi e backup leggeri. Il problema è che un canale è una lunga lista di messaggi in ordine cronologico: niente cartelle, nessun modo di rinominare o spostare un file, e ritrovare qualcosa dopo qualche centinaio di invii diventa faticoso.

GramVault mette sopra quel canale un vero file system virtuale:

- i file vengono caricati nel canale come normali documenti, **byte per byte, senza conversioni**;
- cartelle, nomi e spostamenti vivono in un catalogo locale veloce, sul tuo PC;
- ogni modifica viene registrata anche nel canale stesso, così l'organizzazione **si può ricostruire da zero** su un PC nuovo partendo solo da Telegram.

## Cosa potrai fare

| | |
| --- | --- |
| 📁 **Cartelle** | Cartelle annidate, breadcrumb, albero laterale e tabella con nome, dimensione e stato |
| ⬆️ **Importare** | Trascinare file o intere directory; l'import è riprendibile se si interrompe |
| ⬇️ **Scaricare e aprire** | Scaricare file o cartelle intere, oppure aprire un file direttamente con il programma associato |
| ✏️ **Riorganizzare** | Rinominare e spostare senza ricaricare nulla: cambia solo il catalogo |
| 🔎 **Cercare** | Ricerca rapida in tutto l'archivio per inizio del nome, anche offline |
| ♻️ **Deduplicare** | Lo stesso file caricato due volte occupa spazio su Telegram una volta sola |
| 🗑️ **Cestino** | Eliminazione logica con ripristino; niente viene cancellato da Telegram in automatico |
| 📶 **Offline** | Sfogliare l'archivio e aprire i file già in cache anche senza connessione |
| 🔁 **Recupero** | Su un PC nuovo, ricollegarsi al canale e ritrovare tutte le cartelle com'erano |
| 📋 **Coda trasferimenti** | Avanzamento, annullamento e ripresa dopo un crash o un riavvio |

## Come funziona, in breve

```mermaid
flowchart LR
    subgraph PC["Il tuo PC"]
        UI["GramVault<br/>(explorer)"]
        DB[("Catalogo locale<br/>cartelle e nomi")]
        Cache[("Cache dei file<br/>già scaricati")]
    end
    subgraph TG["Telegram — canale privato"]
        Files["📄 Documenti<br/>(i tuoi file)"]
        Log["🧾 Registro delle modifiche<br/>+ checkpoint"]
    end
    UI <--> DB
    UI <--> Cache
    UI -- "upload / download" --> Files
    UI -- "ogni modifica" --> Log
    Log -. "ricostruzione su un PC nuovo" .-> DB
```

1. Quando importi un file, GramVault ne calcola l'impronta (SHA-256) e lo carica nel canale come documento.
2. Ogni operazione (crea cartella, rinomina, sposta, cestina…) diventa un piccolo evento numerato e concatenato al precedente, pubblicato nel canale solo dopo che Telegram ha confermato l'upload dei dati.
3. Il catalogo sul PC si aggiorna solo quando l'evento è confermato. Così la navigazione è immediata e l'archivio remoto resta sempre la fonte di verità.
4. Periodicamente GramVault salva nel canale un'istantanea completa (checkpoint), che rende veloce il recupero su una nuova installazione.

Nel canale vedrai quindi i tuoi file più alcuni piccoli documenti tecnici di GramVault. Non cancellarli: servono a ricostruire l'archivio.

## Download e utilizzo

> La prima versione non è ancora pubblicata. Quando sarà pronta la troverai nella pagina **Releases** di questo repository.

**Requisiti previsti**

- Windows a 64 bit.
- Un account Telegram personale (non serve un bot).
- Un canale privato dedicato, in cui il tuo account può pubblicare. Puoi crearne uno nuovo apposta.

**Come si userà**

1. **Scarica** il pacchetto Windows dalla pagina Releases e verifica il checksum pubblicato accanto.
2. **Accedi** con il tuo numero di telefono, il codice ricevuto da Telegram ed eventualmente la password di verifica in due passaggi. La sessione resta salvata in modo protetto da Windows: al riavvio non serve rifare il login.
3. **Scegli il canale** da usare come archivio. GramVault controlla che sia privato e che tu possa scriverci, e non inizializza mai un canale che contiene già un altro archivio senza chiedertelo.
4. **Trascina dentro** file e cartelle, organizzali e ritrovali quando ti servono.
5. **Cambi PC?** Installa GramVault, accedi, seleziona lo stesso canale: cartelle e nomi vengono ricostruiti dal canale.

GramVault non include credenziali API. Al primo avvio ognuno inserisce il proprio api_id e api_hash, ottenuti gratuitamente su [my.telegram.org](https://core.telegram.org/api/obtaining_api_id) con il proprio account. Restano solo sul tuo PC. Durante lo sviluppo le stesse credenziali si leggono da un file `.env` locale.

## Da sapere prima di affidargli i tuoi file

- **Non è cifrato end-to-end.** Un canale privato non è una chat segreta: Telegram può leggerne i contenuti. La prima versione non aggiunge cifratura propria, quindi non usarla per dati sensibili.
- **Non è un backup.** Se perdi l'account o il canale, perdi anche i file. Tieni una copia indipendente di ciò che conta.
- **Un solo PC alla volta può modificare un archivio.** Puoi consultarlo da un altro PC dopo il recupero, ma non scriverci da due PC insieme.
- **Non è un'unità di rete.** I file si aprono come copie: se modifichi una copia, ricaricala esplicitamente come nuova versione.
- **Valgono i limiti di Telegram** sulla dimensione dei file del tuo account; nella prima versione i file più grandi vengono rifiutati, non spezzati.
- **Lo spazio non è garantito.** Telegram non promette di conservare i file per sempre né senza limiti. In particolare cancella gli account rimasti inattivi, con tutti i loro dati: per default dopo 18 mesi, e il periodo si cambia nelle impostazioni di privacy di Telegram. È una regola di Telegram, non di GramVault.
- **Usa l'API di Telegram.** GramVault è un client non ufficiale: usarlo significa accettare i [termini delle API di Telegram](https://core.telegram.org/api/terms) e i [termini di servizio](https://telegram.org/tos).

GramVault è un progetto indipendente, gratuito e non commerciale. Non è affiliato, approvato o sponsorizzato da Telegram. Telegram è un marchio dei rispettivi proprietari.

## A che punto siamo

| Fase | Contenuto | Stato |
| --- | --- | --- |
| Fondamenta | Decisioni di progetto, toolchain Windows, libreria Telegram (TDLib) compilata e verificata | ✅ Fatto |
| Prototipo Telegram | Login con verifica in due passaggi, scelta del canale, upload/download reali verificati con SHA-256 | ✅ Prove reali concluse |
| Catalogo locale | Modello di cartelle e file, database SQLite, coda delle operazioni | ⏳ Da fare |
| Formato remoto | Schema wire, parser rigoroso e fixture; integrazione e replay da implementare | ✅ Formato definito |
| Trasferimenti | Import/export, cache, deduplicazione, ripresa dopo crash | ⏳ Da fare |
| Recupero | Ricostruzione completa su un PC nuovo | ⏳ Da fare |
| App desktop | Interfaccia explorer completa | ⏳ Da fare |
| Prima release | Test su Windows pulito, pacchetto e guida utente | ⏳ Da fare |

L'avanzamento dettagliato è nelle [issue](https://github.com/Mik1810/GramVault/issues).

Dopo la prima versione si valuteranno: file più grandi del limite Telegram, cifratura lato client, cronologia delle versioni, ricerca nei contenuti, più PC in scrittura e montaggio come unità di Windows.

## Per chi sviluppa

GramVault è scritto in **Rust**: interfaccia con egui, catalogo SQLite, Telegram tramite [TDLib](https://github.com/tdlib/td). Per contribuire o compilare:

- [PLAN.md](PLAN.md): architettura, scelte e roadmap.
- [docs/BUILD_WINDOWS.md](docs/BUILD_WINDOWS.md): toolchain, compilazione di TDLib e ambiente WSL.

## Licenza

GramVault è software libero, distribuito con la [GNU Affero General Public License v3.0 o successiva](LICENSE) (`AGPL-3.0-or-later`). Puoi usarlo, studiarlo, modificarlo e ridistribuirlo. Chi distribuisce una versione modificata, anche come servizio in rete, deve pubblicarne il codice sorgente con la stessa licenza.

Le dipendenze mantengono le proprie licenze (MIT, Apache-2.0, Boost 1.0 per TDLib e altre), elencate in [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md).
