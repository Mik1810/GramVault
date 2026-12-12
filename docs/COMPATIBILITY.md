# Compatibilità tra versioni

Cosa resta leggibile da una versione di GramVault all'altra (#83). Dalla 1.0.0 queste sono promesse per tutte le versioni 1.x; prima valgono già come regola di sviluppo.

## Garantito

- **Il canale.** Il [protocollo v1](PROTOCOL_V1.md#12-schema-wire-congelato-gv-10) è congelato byte per byte e le versioni successive continuano a leggere gli archivi esistenti dalla 0.1.0 in poi. I file oltre 2 GB divisi in parti (#87) estendono il v1 con due tipi di evento controllati dalle fixture in `tests/fixtures/protocol/v1-parts`. A partire dalla 1.3.0, i nuovi archivi con cifratura facoltativa usano il [protocollo v2](PROTOCOL_V2.md), controllato dalle fixture in `tests/fixtures/protocol/v2`.
- **Il catalogo locale.** Il catalogo SQLite ha uno schema numerato (oggi 20). Una versione più nuova lo migra da sola all'apertura, dopo averne salvato una copia nella cartella `backups` accanto al catalogo. Il test `compat_flow` di `gramvault-app` apre un catalogo di esempio per ogni schema, in `tests/fixtures/catalog/schema-<N>`, e controlla che migrazione e contenuto restino intatti. `schema-11` è stato creato dalla 0.3.0 con cartelle, file, rinomina, spostamento e cestino. `schema-12` e `schema-13` risalgono all'introduzione dei file a parti e del loro invio una parte alla volta. `schema-14` aggiunge il supporto agli archivi cifrati e `schema-15` consente di registrare i documenti `KEY` nella scansione (#90). `schema-16` aggiunge la coda locale dei download e il numero di parti completate. `schema-17` ricostruisce gli indici di ricerca con il case folding Unicode. Un catalogo più vecchio aperto in sola lettura usa la ricerca precedente fino alla migrazione. `schema-18` toglie la cache locale dei download. `schema-19` aggiunge le tabelle della regola dello sdoppiamento (STORAGE-03) e riesamina gli archivi bloccati da uno sdoppiamento con le versioni precedenti. `schema-20` conserva le operazioni lasciate fuori da un riallineamento. Le fixture dal 14 al 20 contengono un archivio v1.
- **La ricostruzione.** Il catalogo è una copia locale: se va perso, scegliendo di nuovo il canale come archivio esistente GramVault lo ricostruisce dall'ultimo checkpoint e dagli eventi successivi, come su un PC nuovo.
- **Sessione, credenziali e impostazioni.** Restano dopo un aggiornamento, su ogni pacchetto: non serve accedere di nuovo né reinserire le credenziali API.

## Non garantito

- **Un archivio cifrato letto da una versione precedente.** Per aprire un archivio v2 serve GramVault 1.3.0 o successivo.
- **Tornare a una versione precedente.** Un catalogo migrato da una versione più nuova viene rifiutato dalle precedenti (`NewerSchema`): per tornare indietro serve la copia in `backups` o la ricostruzione dal canale.
- **Un file a parti letto da una versione precedente.** Fino alla 1.1.0 GramVault non conosce i file divisi in parti. Quando ne trova uno nel canale si ferma prima di quell'evento e apre l'archivio in sola lettura, com'era fino a lì. La finestra dice che il canale contiene modifiche di una versione più recente di GramVault. Un checkpoint che contiene parti viene scartato e l'archivio si ricostruisce dagli eventi, fino allo stesso punto. Per quelle versioni le didascalie delle parti sono marker non validi: restano nella diagnostica, senza effetti sul catalogo.
- **Cache e file temporanei.** File scaricati e verificati, copie temporanee di Telegram, file in preparazione per il caricamento e log tecnico possono cambiare formato o essere svuotati da una versione all'altra. Non contengono niente che non stia nel canale o nella cartella dei download.
- **Due pacchetti sullo stesso PC.** Il Flatpak tiene i dati nella propria cartella, separata da quella del `.deb` e dell'AppImage: passando dall'uno all'altro l'archivio si riapre dal canale.

## Per chi sviluppa

- Un cambio di schema del catalogo è una migrazione nuova in `crates/catalog/src/migrations.rs` e una fixture nuova in `tests/fixtures/catalog/schema-<N>`, creata dal test ignorato `write_the_catalog_fixture`, con il suo numero aggiunto a `FIXTURE_SCHEMAS` in `compat_flow`. Le fixture precedenti non si rigenerano: devono continuare ad aprirsi.
- Cambiare una fixture esistente del protocollo significa cambiare il formato del canale: richiede una revisione esplicita di [PROTOCOL_V1](PROTOCOL_V1.md) e, dopo la 1.0.0, una nuova versione del protocollo accanto alla v1.
- Un'estensione che lascia intatti i byte esistenti, come i file a parti (#87), entra nel v1 con tipi di evento nuovi e fixture proprie accanto a quelle v1. Le versioni precedenti devono leggerla come `unknown_event_kind`, cioè come modifiche di una versione più recente, e mai come un evento non valido.
