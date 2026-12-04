# Compatibilità tra versioni

Cosa resta leggibile da una versione di GramVault all'altra (#83). Dalla 1.0.0 queste sono promesse per tutte le versioni 1.x; prima valgono già come regola di sviluppo.

## Garantito

- **Il canale.** Il formato dei documenti nel canale è il protocollo v1, congelato byte per byte in [PROTOCOL_V1](PROTOCOL_V1.md#12-schema-wire-congelato-gv-10) e controllato dalle fixture di `tests/fixtures/protocol/v1`. Ogni versione legge gli archivi creati da qualsiasi versione precedente, dalla 0.1.0 in poi. Un formato nuovo, come la futura cifratura lato client, si aggiunge accanto al v1 senza sostituirlo: le versioni successive continuano a leggere gli archivi v1.
- **Il catalogo locale.** Il catalogo SQLite ha uno schema numerato (oggi 11). Una versione più nuova lo migra da sola all'apertura, dopo averne salvato una copia nella cartella `backups` accanto al catalogo. Il test `compat_flow` di `gramvault-app` apre il catalogo di esempio di `tests/fixtures/catalog/schema-11`, creato dalla 0.3.0 con cartelle, file, rinomina, spostamento e cestino, e controlla che migrazione e contenuto restino intatti.
- **La ricostruzione.** Il catalogo è una copia locale: se va perso, scegliendo di nuovo il canale come archivio esistente GramVault lo ricostruisce dall'ultimo checkpoint e dagli eventi successivi, come su un PC nuovo.
- **Sessione, credenziali e impostazioni.** Restano dopo un aggiornamento, su ogni pacchetto: non serve accedere di nuovo né reinserire le credenziali API.

## Non garantito

- **Tornare a una versione precedente.** Un catalogo migrato da una versione più nuova viene rifiutato dalle precedenti (`NewerSchema`): per tornare indietro serve la copia in `backups` o la ricostruzione dal canale.
- **Cache e file temporanei.** File scaricati e verificati, copie temporanee di Telegram, file in preparazione per il caricamento e log tecnico possono cambiare formato o essere svuotati da una versione all'altra. Non contengono niente che non stia nel canale o nella cartella dei download.
- **Due pacchetti sullo stesso PC.** Il Flatpak tiene i dati nella propria cartella, separata da quella del `.deb` e dell'AppImage: passando dall'uno all'altro l'archivio si riapre dal canale.

## Per chi sviluppa

- Un cambio di schema del catalogo è una migrazione nuova in `crates/catalog/src/migrations.rs` e una fixture nuova in `tests/fixtures/catalog/schema-<N>`, creata dal test ignorato `write_the_catalog_fixture`. Le fixture precedenti non si rigenerano: devono continuare ad aprirsi.
- Cambiare una fixture del protocollo significa cambiare il formato del canale: richiede una revisione esplicita di [PROTOCOL_V1](PROTOCOL_V1.md) e, dopo la 1.0.0, una nuova versione del protocollo accanto alla v1.
