# Validazione

Riepilogo delle verifiche eseguite fino alla release `v0.2.0` (4 dicembre 2026). I dettagli e i comandi sono nei resoconti `docs/validation/GV-*.md`. Qui compaiono solo esiti effettivamente ottenuti; gli obiettivi non ancora misurati sono elencati a parte.

## Come si esegue

    bash scripts/check-dev.sh            # fmt, clippy -D warnings, test del workspace, verificatore dei bundle
    bash scripts/check-dev.sh <package>  # controllo mirato

In CI, a ogni push su `dev`: il workflow CI su Linux e Windows, e il workflow TDLib (smoke nativo su Windows) quando servono. I pacchetti si costruiscono e verificano su ogni PR verso `main`.

## Esiti

| Blocco | Ambito | Ambiente | Esito |
| --- | --- | --- | --- |
| GV-00…GV-03 | Decisioni, toolchain, workspace, adattatore TDLib | WSL, CI Linux/Windows, smoke nativo | Passato |
| GV-05 | Invio e download reali, ciclo di vita della sessione | Canale personale autorizzato, Sandbox Windows | Passato (2 documenti sintetici) |
| Bootstrap | Pubblicazione e rilettura del bootstrap | CLI Windows, canale privato dedicato | Passato |
| GV-06…GV-12 | Dominio, catalogo, navigazione, outbox, protocollo, reducer, backend simulato | WSL, CI | Passato |
| GV-13, GV-14 | Staging, deduplicazione, upload e commit | WSL, CI; prova sul canale non fatta | Passato offline |
| GV-15 | Scheduler, retry, cancellazione | WSL, CI | Passato offline |
| GV-16 | Download, export, apertura | WSL, CI Windows | Passato offline |
| GV-17 | Rinomina, spostamento, cestino e ripristino | WSL, CI | Passato offline |
| GV-18 | Import ed export di cartelle, uscita M4 | WSL, CI | Passato offline |
| GV-19 | Scansione della history e replay | WSL, CI | Passato offline |
| GV-20 | Checkpoint e restore | WSL, CI | Passato offline |
| GV-21 | Riconciliazione e report | WSL, CI | Passato offline |
| GV-22 | Ponte core/GUI, sessione Telegram e azioni nel runtime desktop | WSL, CI Desktop prototype, finestra Windows sulla sessione reale | Avvio, caricamento sotto 2 GB, barra di avanzamento, download, Impostazioni, rinomina, spostamento, cestino e ripristino provati il 29/11 |
| Vault reale | Upload, export, checkpoint, restore e riconciliazione con la CLI Windows | Canale privato dedicato | Passato, 4 difetti corretti ([LIVE_VAULT](validation/LIVE_VAULT.md)) |
| Due PC reali (STORAGE-01) | Ricostruzione su un PC nuovo e conflitto tra due PC, Windows `dev` e Ubuntu 1.3.0 | Archivio di test e canale usa e getta | Passato l'11/12: stesso catalogo ricostruito, conflitto rilevato da entrambi e modifiche bloccate; dal 11/12 (STORAGE-02) le modifiche dell'altro PC arrivano da sole in pochi secondi ([STORAGE-01](validation/STORAGE-01.md)) |
| Recupero reale (#26) | Interruzione dopo la conferma remota, installazione nuova, export verificato senza rete | CLI Windows, canale privato dedicato | Passato il 29/11: stessa head e stesso hash, una sola applicazione ([GV-26-RECOVERY](validation/GV-26-RECOVERY.md)) |
| Primo avvio da una cartella dati vuota | Accesso dalla finestra, Ricostruisci, Usa come archivio, Esci da Telegram | Finestra Windows sulla sessione reale | Passato il 30/11: accesso da zero; catalogo di un archivio esistente ricostruito leggendo il canale; canale vuoto reso archivio; sessione chiusa e cancellata dal PC. Corretti: elenco del selettore non aggiornato, testi con «vault», finestra rimasta su Esplora file dopo l'uscita. Riprovati il 30/11: codice sbagliato con messaggio d'errore chiaro sotto il modulo, uscita con ritorno immediato alla schermata di accesso |
| Nuovo archivio dalla finestra | «Crea archivio», poi passaggio fra due archivi con «Cambia canale» | Finestra Windows sulla sessione reale | Passato il 30/11: canale privato creato e bootstrap pubblicato e verificato in circa 1 s; l'elenco mostra solo i 2 canali creati dall'account; il passaggio fra i due archivi apre il catalogo giusto |
| Rete e riautorizzazione | Wi-Fi staccato e riattaccato con il vault aperto | Finestra Windows sulla sessione reale | Passato il 29/11: «Rete assente» subito a Wi-Fi staccato; riconnessione circa 2,5 s dopo il ritorno del Wi-Fi; permesso di scrittura ripreso in 180 ms leggendo solo il bootstrap |
| GV-26 | Misure del catalogo (fino a 1 milione di nodi), replay, staging di file grandi, restore | WSL2, build release | Registrate, vedi GV-26 |
| Controllo del canale (#22) | All'apertura, dopo una riconnessione e su comando; resoconto nella finestra | Finestra Windows sulla sessione reale | Passato il 1/12: controllo all'apertura alle 17:07:04 (52 ms); Wi-Fi staccato e riattaccato, permesso ripreso alle 17:09:20; controllo dopo la riconnessione alle 17:12:06, cioè dopo i 5 minuti minimi (106 ms), nessun problema e nessun avviso. «Controlla il canale» mostra il resoconto in righe. L'avviso con resoconto per un controllo che trova problemi è coperto solo da test, perché provarlo richiederebbe di alterare il canale |
| Finestra che si adatta (#53) | Esplora file, Impostazioni, schermata d'avvio, menu e avvisi a ogni dimensione | Finestra Windows sulla sessione reale, scale 125/150/175% | Passato il 1/12, vedi sotto |
| Misure di #27 | Memoria durante un download di 120 MiB, ripristino nei casi difficili, costo sul canale per tipo di operazione | Canale reale e canale simulato | Registrate il 2/12 in [GV-26](validation/GV-26.md); #27 chiusa |
| Configurazione guidata (#28) | Benvenuto, credenziali API cifrate con DPAPI, accesso, archivio, pronto; nessuna pagina di sola attesa | Build Windows su cartella dati vuota con credenziali finte; anteprima con stati simulati | Passato il 2/12: navigazione, controllo dei campi, file cifrato senza l'hash in chiaro, riavvio diretto all'accesso. Dalla stessa build installata: configurazione completa con accesso vero e nuovo archivio creato dall'utente |
| Pacchetto MSI (#28) | Contenuto, DLL fissate, licenze, assenza di segreti, avvio senza toolchain | `scripts/verify-msi.mjs` in locale e in CI; eseguibile estratto con PATH minimo | Passato il 2/12: 18 file, 15 DLL identiche al manifest, api_hash di sviluppo assente; TDLib caricata dalla cartella dell'eseguibile |
| Installazione reale (#28) | MSI della CI installato, caricamento, download e apertura, disinstallazione | PC di sviluppo, cartella dati vuota, canale di prova | Passato il 2-3/12: file da 1,48 GB e da 500 MB caricati e confermati; un file scaricato, verificato e aperto; la disinstallazione lascia intatta la cartella dati. PC pulito con utente standard escluso dal maintainer |
| Pagina della licenza dell'installer | Paragrafi interi e spaziatura | Installer aperto con l'automazione di Windows fino alla licenza, poi annullato | Passato il 3/12 sulla build di 475ca5f |
| Release (#28) | Workflow `release.yml`: controllo delle versioni, MSI, attestazione, bozza | GitHub Actions | `v0.1.0` e `v0.1.1` create in bozza al primo giro e pubblicate come pre-release dal maintainer |
| Sito della guida (#29) | Build VitePress e pubblicazione su GitHub Pages | Locale e GitHub Actions | Pubblicato il 3/12 su [mik1810.github.io/GramVault](https://mik1810.github.io/GramVault/): home, pagine della guida, immagini e fogli di stile raggiungibili |
| Interfaccia in inglese (#76) | Ogni pagina nelle due lingue, errori con Details e Copy, selettore degli archivi | Finestra Windows sulla sessione reale, finestra normale e minima | Passato il 3/12 dal maintainer |
| App su Linux (#60) | Portachiavi, accesso, apertura dell'archivio, caricamento con il selettore del portale, download, apertura con `xdg-open`, riavvio con riapertura automatica | Ubuntu 26.04 in WSL con WSLg, build locale, sessione reale | Passato il 3/12 |
| Pacchetto .deb (#60) | Contenuto, permessi, dipendenze, libtdjson fissata, glibc ammessa | `scripts/verify-deb.mjs` in locale e in CI | Passato il 4/12: 10 file di root, libtdjson identica a `native/artifacts.linux-x64.json`, eseguibile e libreria su glibc 2.34 (massimo 2.35) |
| Installazione del .deb (#60) | `.deb` della CI installato con apt e avviato da `/usr/bin` | Ubuntu 26.04 in WSL con WSLg | Passato il 4/12: archivio aperto anche con il portachiavi da sbloccare (dopo la correzione che non blocca più la finestra in attesa), licenza e avvisi aperti da `/usr/share/doc/gramvault`. Ubuntu 22.04 pulito in VirtualBox il 4/12, con il `.deb` della release: installazione, configurazione, accesso, ricostruzione dell'archivio dal canale e caricamenti riusciti, portachiavi senza richieste |
| Release con due pacchetti (#60) | `release.yml`: MSI e `.deb` in parallelo, attestazioni, bozza | GitHub Actions | `v0.2.0` creata in bozza al primo giro il 4/12, con `gramvault-0.2.0-x64.msi` e `gramvault-0.2.0-amd64.deb` |

"Passato offline" vuol dire: catalogo SQLite reale con il backend Telegram simulato e persistente, senza account né canale.

### Finestra che si adatta (#53)

Prova del 1 dicembre 2026 con la build di `dev` (fino a `51348df`), regole in [WINDOW_LAYOUT.md](WINDOW_LAYOUT.md). Le dimensioni sono in px logici della finestra esterna; il minimo di Tauri è 720×460 di contenuto, cioè 734×498 con bordi e titolo. Gli screenshot restano sul PC di prova perché mostrano nomi di canali personali.

| Scala | Finestra | Esito |
| --- | --- | --- |
| 125% | 880×580 (partenza) | Tutti i comandi in barra, tutte le colonne senza scorrimento orizzontale. Le colonne dopo Nome sono larghe quanto il loro valore più lungo, con la freccia d'ordinamento attiva provata su Dimensione e Caricato il (prima, con larghezze fisse, compariva una barra superflua a 150%). |
| 125% | 734×498 (minima) | Esporta nel «…», Rinomina ed Elimina a icona con tooltip, percorso raccolto nel «…», Dettagli apribile, elenco con scorrimento orizzontale interno; barra laterale con piè di pagina sempre visibile; Impostazioni a una colonna con risultati degli strumenti nella riga; schermata d'avvio scorrevole; menu degli archivi e campo di rinomina dentro la finestra. |
| 125% | Massimizzata | Comandi tutti in barra, colonne fisse, Nome allargato. |
| 150% | Partenza, minima, massimizzata | Come a 125%; Dettagli aperto a finestra massimizzata. |
| 175% | Minima con Dettagli aperto | Elimina ed Esporta nel «…», Dettagli leggibile, Impostazioni in vista. Lo schermo è di circa 1097×617 px logici. |
| 200% | Non provata | Su uno schermo 1920×1080 il 200% richiede la scala personalizzata, che vale per tutti gli schermi e chiede di disconnettersi. Darebbe uno schermo di 960×540 px logici, in cui la finestra minima (734×498) entra. |

Corretti durante la prova: «Impostazioni» spariva dalla barra laterale in una finestra bassa; il risultato degli strumenti di manutenzione copriva i pulsanti sottostanti con il JSON grezzo; il tooltip delle righe mostrava istruzioni invece di nome completo, tipo, dimensione e data; testi con «vault»; barra orizzontale superflua a 150%.

Non provati: dimensione del testo di Accessibilità (rimandata dal maintainer) e ordine del fuoco dopo un cambio di layout con lettore di schermo.

### Accessibilità del desktop (UI-02)

Il 10 dicembre, verifica in WebView2 su Windows con un profilo temporaneo, i componenti dell’app e un catalogo simulato. Con la tastiera sono stati verificati il menu degli archivi, la finestra modale di creazione, l’elenco, la conferma del cestino e gli slider. L’albero di accessibilità espone il nome e il valore leggibile della densità e lo stato di selezione delle righe. Durante la modale, il contenuto sottostante è escluso dall’albero. La prova copre ciò che WebView2 espone alle tecnologie assistive.

Il contrasto minimo tra i campioni misurati nei temi chiaro e scuro è risultato **6,42:1** per il testo e **3,59:1** per bordi, traccia del cursore e indicatore del focus. Come riferimenti sono stati usati i rapporti di [contrasto del testo](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html) e [contrasto dei controlli](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html) WCAG 2.2.

Con il solo testo simulato al **200%** in una finestra di **720 × 460 px**, sono rimasti raggiungibili Impostazioni, il dialogo di creazione e la conferma del cestino. La selezione da tastiera ha continuato a funzionare attraversando una pagina dell’elenco virtualizzato. La scala è stata applicata nella pagina di prova, con le impostazioni globali di Windows intatte.

## Non eseguito

- **PC pulito con utente standard**: escluso dal maintainer il 2 dicembre. L'MSI è stato installato e usato su una cartella dati vuota del PC di sviluppo.
- **Limite della cache di TDLib**: coperto solo dai test offline, perché sulla sessione reale la cache resta vuota (la copia di TDLib viene cancellata dopo ogni verifica).
- **Dimensione del testo di Accessibilità**: non richiesta per la v1.
- **Caricamento fallito su un altro PC** (#71): non riprodotto sul PC di sviluppo con lo stesso file; in attesa dei dati dell'utente. Non perde dati confermati: il file non entra nell'archivio.

Blocchi di condivisione, nomi riservati, percorsi oltre 260 caratteri e giunzioni sono provati dal 1 dicembre con test Windows, che girano anche nella CI `windows-2022` (#62).

## Matrice dei guasti (#26)

Ogni caso della specifica e i test automatici offline che lo coprono, ripetibili senza credenziali con `bash scripts/check-dev.sh`. "Offline" vuol dire catalogo SQLite reale con il backend Telegram simulato e persistente. Una riga senza copertura è indicata come tale.

| Caso | Test (file: funzione) | Copertura |
| --- | --- | --- |
| Nome/ciclo | `domain/tests/tree_rules.rs`: `nfc_and_unicode_lowercase_collide_in_the_same_active_namespace`, `a_move_checks_ancestors_and_rejects_self_and_descendant_cycles`; `app/tests`: `move_and_rename_touch_only_their_node_and_cycles_are_refused` | Offline |
| Crash prima del send | `catalog/src/outbox/tests.rs`: `known_data_retry_resumes_its_phase_and_cancellation_keeps_orphan_audit`; `app/tests/fake_remote.rs`: `recovery_at_each_cut_matches_uninterrupted_catalog` | Offline |
| Crash dopo i dati | `reconcile_flow.rs`: `uncertain_sends_resolve_and_data_without_event_stays_ready`; `upload_flow.rs`: `resumes_a_published_copy_without_the_source_and_never_resends_pending_data` | Offline |
| Conferma persa | `upload_flow.rs`: `lost_data_and_event_responses_recover_once_and_the_next_job_reuses_the_blob`; `committer/tests.rs`: `ambiguous_send_blocks_other_intents_until_the_same_bytes_are_confirmed`; `checkpoint_flow.rs`: `pending_or_uncertain_sends_are_confirmed_from_the_history` | Offline; sul canale reale l'invio in attesa è stato confermato dalla history ([LIVE_VAULT](validation/LIVE_VAULT.md)) |
| Crash dopo la conferma | `fake_remote.rs`: `recovery_at_each_cut_matches_uninterrupted_catalog`; `outbox/tests.rs`: `crash_after_committed_transition`; `apply/tests.rs`: `commit_failure_rolls_back_projection_ledger_head_and_local_completion` | Offline; sul canale reale l'evento interrotto è stato applicato una volta, sia ricostruendo da zero sia riprendendo ([GV-26-RECOVERY](validation/GV-26-RECOVERY.md)) |
| Duplicato | `fake_remote.rs`: `newest_first_history_waits_for_gap_ignores_duplicate_and_blocks_conflict`; `apply/tests.rs`: `recorded_receipt_cannot_reuse_another_events_message_id` | Offline |
| Fork | `apply/tests.rs`: `fork_is_sticky_for_operation_id_locator_and_previous_hash_conflicts`; `checkpoint_flow.rs`: `broken_candidates_fall_back_and_never_mix_into_the_restore` | Offline |
| Gap | `apply/tests.rs`: `gap_candidates_are_durable_and_only_apply_when_the_prefix_arrives`, `candidate_budget_keeps_gap_blocked_until_an_unbuffered_high_event_arrives`; `checkpoint_flow.rs`: `a_gap_after_the_checkpoint_stops_at_the_coherent_head` | Offline |
| Versione nuova | `apply/tests.rs`: `unsupported_protocol_and_wrong_writer_stop_only_the_bound_vault`; `catalog/src/tests.rs`: `newer_and_foreign_databases_are_not_adopted_or_migrated`; `protocol/src/caption.rs`: `foreign_and_future_captions` | Offline |
| File corrotto | `cache/tests.rs`: `wrong_bytes_are_deleted_and_never_take_the_name`; `download_flow.rs`: `interrupted_or_offline_downloads_write_nothing`, `a_corrupt_part_is_refused_and_the_file_is_rebuilt_later` | Offline |
| Cancellazione dalla cache | `reconcile_flow.rs`: `copies_deletions_altered_bytes_orphans_and_lost_access_are_reported` (cancellazione dalla cache distinta da quella permanente) | Offline |
| Cancellazione remota | `fake_remote.rs`: `pending_cancel_permission_failure_and_remote_deletion_are_distinct`; `download_flow.rs`: `missing_copies_are_recorded_and_exports_write_verified_bytes` | Offline |
| Disco pieno | `staging/tests.rs`: `rejects_limits_and_changes_after_the_source_snapshot`; `catalog/src/tests.rs`: `backup_disk_reserve_and_timeout_fail_without_schema_changes` | Offline |
| File mutato | `staging/tests.rs`: `rejects_limits_and_changes_after_the_source_snapshot`, `never_reads_through_a_symlink_source_or_ancestor`. Limite: lo snapshot confronta dimensione e data di modifica, e su Linux anche dispositivo, inode e ctime. Una modifica che lascia uguali questi metadati non è rilevabile durante la copia | Offline |
| Permessi revocati | `session/tests.rs`: `transient_disconnect_revocation_and_auth_invalidation_revoke_tokens`; `fake_remote.rs`: `pending_cancel_permission_failure_and_remote_deletion_are_distinct`; `reconcile_flow.rs`: `copies_deletions_altered_bytes_orphans_and_lost_access_are_reported` | Offline; la revoca per aggiornamento è stata osservata sul canale reale |
| Restore | `checkpoint_flow.rs`: `a_checkpoint_and_later_events_restore_the_same_catalog_in_a_new_directory`; `checkpoint/tests.rs`: `records_restore_into_an_empty_catalog_and_orphans_are_refused` | Offline; sul canale reale stessa head e stesso albero |
| Checkpoint incompleto | `protocol/tests/v1_fixtures.rs`: `checkpoint_rejects_damaged_or_incomplete_parts`; `fake_remote.rs`: `interrupted_checkpoint_is_discoverable_only_after_root_publication`; `checkpoint_flow.rs`: `broken_candidates_fall_back_and_never_mix_into_the_restore` | Offline |
| Processo terminato (#125) | `crash_flow.rs`: `uploads_survive_a_crash_after_every_document_sent`, `a_checkpoint_survives_a_crash_after_every_document_sent`, `the_checkpoint_cleanup_survives_a_crash_after_every_deletion` | Processi reali, Telegram simulato |
| Offline | `download_flow.rs`: `interrupted_or_offline_downloads_write_nothing`; `driver/tests.rs`: `offline_only_status_close_and_logout_stay_available` | Offline |
| Due processi locali | `apps/cli/tests/process_lock.rs`: `a_second_process_cannot_write_and_a_killed_owner_releases_the_lock`; `runtime.rs`: `runtime_locks_before_catalog_open_and_releases_after_shutdown` | Processi reali |
| Parser ostile | `protocol/src/strict.rs`: `rejects_each_violation_with_a_stable_error`, `rejects_bom_trailing_data_and_invalid_text`, `accepts_budgeted_documents` | Offline |
| Export ostile | `domain/tests/values.rs`: `export_validation_is_separate_and_never_sanitizes_or_resolves_a_host_path`; `folders/paths.rs`: `unsafe_names_are_mapped_deterministically_without_truncation`; `export_flow.rs`: `resume_never_overwrites_a_file_that_appeared_meanwhile`; solo Windows: `a_junction_is_refused_as_a_folder_export_destination`, `cache/tests.rs`: `a_junction_is_refused_as_an_export_destination`, `import_flow.rs`: `junctions_are_never_followed_by_an_import` | Offline e CI Windows |

### Processo terminato a metà (#125)

Un secondo processo lavora sullo stesso archivio e termina di colpo dopo l'ennesima modifica conservata dal canale simulato, prima di saperlo. Il test riparte da ciò che è rimasto su disco. Si prova ogni punto, non un campione: parti di un file, file intero ed eventi; parti e radice di un checkpoint nuovo; ogni cancellazione di quelli vecchi. Poi albero, contenuto dei file e numero di documenti sul canale devono essere quelli di un'esecuzione mai interrotta; per i checkpoint, anche un'installazione nuova deve ricostruire lo stesso catalogo.

```text
cargo test -p gramvault-app --test fake_remote crash_flow
```

Limite: simula la fine del processo, non la perdita di corrente con scritture non ancora arrivate sul disco.

La prova reale minima di #26 (interruzione dopo la conferma remota, ripartenza su un'installazione nuova ed export verificato senza rete) è passata il 29 novembre: [GV-26-RECOVERY](validation/GV-26-RECOVERY.md).

## Checklist prima della release

### v0.2.0

Stato al 4 dicembre 2026:

- [x] **Workspace pulito da segreti e dati personali.** `verify-msi.mjs` e `verify-deb.mjs` accettano solo l'elenco chiuso di file previsto; `verify-msi.mjs` cerca l'api_hash di sviluppo in ogni byte.
- [x] **Test passati sull'head rilasciata.** CI verde su `6e12980` (tag `v0.2.0`): Workspace checks Linux e Windows, smoke nativo Windows, Desktop prototype con MSI, Desktop Linux con `.deb`; `bash scripts/check-dev.sh` passato su `dev`.
- [x] **Interfaccia in due lingue.** Provata dal maintainer in inglese e in italiano sulla sessione reale (#76).
- [x] **App su Linux.** Accesso, caricamento, download, apertura e riavvio sulla sessione reale in WSLg; `.deb` della CI installato con apt.
- [x] **Installazione su un sistema pulito.** Ubuntu 22.04 in VirtualBox il 4/12, con `gramvault-0.2.0-amd64.deb` della release: installazione con apt, configurazione e accesso, archivio esistente ricostruito dal canale, caricamenti confermati, portachiavi sbloccato dal login senza richieste.
- [x] **Pacchetti verificati e attestati.** Contenuto controllato in CI, attestazione di provenienza per entrambi i file.
- [x] **Nessun difetto aperto che possa falsificare un commit o perdere dati confermati.**

Nell'app la versione compare nelle Impostazioni, scheda Informazioni, con l'etichetta di anteprima per le versioni 0.x, come le release su GitHub.

### v0.1.0 e v0.1.1

Stato al 3 dicembre 2026:

- [x] **Workspace pulito da segreti e dati personali.** Repository e cronologia controllati prima di renderli pubblici (30/11); `verify-msi.mjs` esclude dal pacchetto credenziali e dati, e cerca l'api_hash di sviluppo in ogni byte.
- [x] **Test unitari e di integrazione passati sull'head rilasciata.** CI verde su `6f6c863` (tag `v0.1.1`): Workspace checks Linux e Windows, smoke nativo, Desktop prototype con MSI.
- [x] **Scenario reale completo.** Archivio creato, caricato, interrotto dopo la conferma remota, recuperato su un'installazione nuova, scaricato e confrontato per hash ([GV-26-RECOVERY](validation/GV-26-RECOVERY.md)); ripetuto in parte dall'app installata il 2-3/12 (caricamento, download e apertura).
- [x] **Restore e export indipendenti.** Restore con stessa head e stesso albero; export verificato senza rete ([GV-26-RECOVERY](validation/GV-26-RECOVERY.md)).
- [x] **Installazione.** MSI della CI installato e usato su una cartella dati vuota; disinstallazione che lascia la cartella dati. PC pulito con utente standard escluso dal maintainer.
- [x] **Benchmark registrati** con dataset e ambiente in [GV-26](validation/GV-26.md).
- [x] **Nessun difetto aperto che possa falsificare un commit o perdere dati confermati.** L'unico difetto aperto, #71, riguarda un caricamento che non parte: il file non entra nell'archivio.
- [x] **Distribuzione a terzi.** Decisione di #46 ([TELEGRAM_TERMS](TELEGRAM_TERMS.md#decisione-del-2-dicembre-2026)); istruzioni sulle credenziali nella configurazione e nella [guida](https://mik1810.github.io/GramVault/guide/getting-started); uso di Telegram dichiarato nel Benvenuto, nel README e nel sito; [privacy](https://mik1810.github.io/GramVault/privacy); licenza e avvisi nel pacchetto (#28).

La presenza di questi documenti, da sola, non soddisfa la checklist: ogni voce rimanda alla sua prova.
