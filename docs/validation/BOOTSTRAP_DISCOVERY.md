# Scansione, bozza e pubblicazione del bootstrap

Dopo la selezione esplicita del canale, il flusso di diagnostica locale accetta i comandi JSON `{"command":"check_bootstrap"}` e `{"command":"prepare_bootstrap"}`. Il primo verifica la cronologia e i documenti di controllo. Il secondo prepara una bozza solo dopo una scansione che indica un canale vuoto. Nessuno dei due pubblica un messaggio o crea un catalogo SQLite.

La scansione continua anche quando una pagina è corta. Ignora il solo messaggio di sovrapposizione e richiede un cursore decrescente. Una pagina di sola sovrapposizione, un errore, il limite di 200 pagine o un timeout di 120 secondi lasciano la cronologia inconcludente. Alla fine confronta il messaggio più recente con `getChat`. La revisione TDLib fissata usa il cursore esatto per chiedere i messaggi precedenti con offset zero. [API TDLib](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1get_chat_history.html) · [Implementazione fissata](https://github.com/tdlib/td/blob/4c6377aa7386c39217878a9a56d581922ad37ca4/td/telegram/OrderedMessage.cpp#L346)

Il controllo scarica solo i documenti bootstrap entro 1 MiB e legge i byte dalla cache TDLib. Controlla il parser wire, la corrispondenza del vault nel marker e l'identità byte per byte delle copie. Un marker sconosciuto, un documento invalido o un vault diverso ferma il controllo. L'unica eccezione alla cronologia vuota è il singolo evento TDLib di creazione del canale, che resta incluso nel conteggio e nel controllo del messaggio più recente. Gli altri messaggi occupano il canale. Eventi, dati o checkpoint GramVault richiedono il percorso di replay prima di autorizzare scritture.

Una sessione può ottenere autorità di scrittura da questo controllo solo se il bootstrap è l'unico controllo del vault e il catalogo locale esistente coincide per account, canale, vault, root, writer, policy e hash iniziale. Il catalogo deve essere al seq 0. Le modifiche rilevanti alla cronologia invalidano il token. Il controllo non abilita il ripristino di un vault che ha già eventi.

La bozza è salvata in `config/bootstrap-draft.json` nella cartella del vault sotto il lock del writer. Conserva i byte esatti insieme ad account, canale e vault. Il retry riusa la stessa identità e lo stesso hash. La bozza lascia `write_authorized` a `false`.

Per pubblicarla, il comando locale `publish_bootstrap` richiede `confirm_chat_id` con l'ID esatto del canale e `genesis_hash` con il valore restituito da `prepare_bootstrap`. Riesamina la cronologia e prende un lock locale per canale e per vault. Registra l'eventuale tentativo per quel canale prima di chiamare TDLib. Se l'esito è incerto, ripetere lo stesso comando tenta la riconciliazione senza reinviare. Questo vale anche dopo un'interruzione tra la registrazione del tentativo e la chiamata a TDLib.

Il risultato di `sendMessage` lascia l'inizializzazione da verificare. Quando la cronologia restituisce un messaggio definitivo con il marker del vault, la CLI rimuove la copia temporanea usata per l'upload, così TDLib può scaricare il documento remoto invece di riusare il percorso locale dell'invio. La bozza e il registro del tentativo restano sul disco. La CLI confronta i byte scaricati con quelli della bozza. Solo da quella conferma salva il locator in `config/bootstrap-receipt.json`, crea il catalogo al seq 0 e abilita la scrittura nella sessione. Dopo un riavvio, un catalogo già creato viene riconosciuto verificando identità e hash. Il lock coordina processi che condividono la cartella dati. Il progetto presuppone un solo writer sul canale anche tra installazioni diverse.

La prova su Windows ha verificato un singolo documento remoto in un canale privato, l'identità dei byte, la ricevuta locale e il catalogo al seq 0. Durante la prova è stato necessario rinominare la copia temporanea dell'upload prima di riconciliare lo stesso tentativo. La rimozione della copia è ora prevista dal codice. I riferimenti personali restano nei report locali.

I test offline coprono pagine corte e sovrapposte, cronologia cambiata, marker invalido, conflitto, duplicati identici, limite di download, corrispondenza con la testa locale e riapertura della bozza. Il fake persistente verifica una risposta persa dopo pubblicazione, la ripresa prima del commit SQLite e l'assenza di reinvii dopo un esito ambiguo. Il job Windows pubblica la stessa CLI usata nei test come artefatto `gramvault-cli-windows-x64`. Resta la prova sul canale reale. La scansione persistente, il recupero del journal e la gestione dei job appartengono alle relative issue aperte.

```bash
bash scripts/dev-wsl.sh test --locked -p gramvault-app bootstrap
bash scripts/check-dev.sh
```
