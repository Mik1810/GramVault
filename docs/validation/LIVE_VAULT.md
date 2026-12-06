# Prova del vault sul canale reale (28 novembre 2026)

Prima prova completa di un vault su un canale Telegram privato reale, con la CLI Windows prodotta dalla CI. Copre la parte reale di #17 (upload e download), #19 (export verificato), #20 (scansione della cronologia e replay), #21 (checkpoint e restore) e #22 (riconciliazione). Era già stata autorizzata dall'utente: stesso canale del bootstrap del 7 novembre, invio di pochi file sintetici, nessuna cancellazione. ID di account, canale e vault restano nei report locali.

## Ambiente

- Windows 11 sul PC di sviluppo, con Smart App Control disattivato dall'utente. La Sandbox di Windows 0.8.114 ora blocca ogni eseguibile non firmato, anche come System.
- La CLI e TDLib vengono dal bundle CI di ogni head provata, verificato con `scripts/verify_ci_bundle.py`: digest GitHub, run, head, 15 DLL e 2 tool.
- I dati di prova sono in una cartella dedicata sotto `.local/`, separata dai dati normali dell'app. Il login l'ha fatto l'utente da terminale, senza eco. Fra un riavvio e l'altro della CLI la sessione è stata conservata.
- Dati: 2 cartelle e 4 file sintetici, circa 3,2 MB in tutto, fra cui un file da 3 MiB e un nome Unicode.

## Risultati

| Passo | Esito |
| --- | --- |
| Bootstrap del 7 novembre | Riletto e verificato: stesso genesis, vault ancora senza eventi |
| `adopt_vault` | Catalogo ricostruito dal canale a seq 0, nessun evento in sospeso |
| Import e upload (#17) | 6 operazioni confermate: head a seq 6, 4 blob, 4 copie remote disponibili |
| `export_vault` (#19) | 6 voci scritte e verificate con il manifest; i 4 file sono identici agli originali |
| `create_checkpoint` (#21) | Una parte da 5.773 byte e la root pubblicate a seq 6 |
| `verify_restore` (#20, #21) | Restore dal checkpoint in un catalogo temporaneo: stessa head e stesso albero; la scansione ha visto 14 messaggi |
| `reconcile` (#22) | Accesso ok, nessun fork, 6 eventi già applicati, nessun invio incerto, 4 copie disponibili, nessun dato orfano |

## Difetti trovati e corretti

I test con il backend finto non potevano mostrarli. Ognuno è stato corretto su `dev`, verificato dalla CI e riprovato sul canale.

1. **Autorità di scrittura revocata dopo l'adozione** (`edb2fe9`, `dcabaa0`). La sessione revoca l'autorità in diversi casi:
   - aggiornamenti del canale;
   - cambi di connessione, che cancellano anche la selezione del canale.

   Il vault ora riverifica prima di ogni uso del canale:
   1. aspetta che la connessione sia pronta;
   2. riseleziona il canale;
   3. rilegge il bootstrap e ricontrolla l'identità del catalogo.

   Il motivo dell'ultima revoca viene registrato.
2. **Invii riusciti mai confermati** (`f40ba6b`). Dopo un invio, TDLib indica come copia locale del documento il nostro file di staging. La verifica, che accetta solo file nella cartella di TDLib, falliva sempre: l'evento restava nello stato di invio senza mai essere riconosciuto. Ora la copia di staging viene messa da parte durante la verifica, così TDLib riscarica il documento dal server e hash e dimensione vengono controllati su quei byte. La stessa correzione vale per export e restore.
3. **Revoca a ogni invio** (`1e0a487`). TDLib manda un `updateMessageContent` anche per i nostri invii, e la sessione lo trattava come una modifica del canale. Ora revoca l'autorità solo una modifica del messaggio di bootstrap verificato, o un documento che diventa un marker di bootstrap o non valido. Gli altri documenti restano verificati con l'hash dalla riconciliazione. Il completamento degli upload riprova se la riverifica trova invii ancora in corso.
4. **Checkpoint non pubblicabile** (`8362c0c`). Le parti erano scritte fuori dalla cartella di staging, che `TdDocuments` accetta come unica origine. Inoltre un invio risposto come «in attesa» veniva trattato come errore. Ora un invio in attesa o incerto si cerca fra i messaggi confermati più recenti, con stessa didascalia e dimensione. Il restore verifica comunque l'hash di ogni parte.

Il primo tentativo di checkpoint è fallito prima di inviare qualunque cosa ed è rimasto nel catalogo come `failed`.

## Diagnostica

Ogni giro del completamento degli upload aggiunge una riga a `logs/vault-trace.jsonl` nella cartella del vault. Ogni riga riporta:
- durata del giro, operazioni avviate e completate;
- stato, tentativi, codice d'errore e prossimo retry di ogni operazione in coda;
- stato della connessione e tipo dell'ultima revoca.

Non contiene contenuti, nomi o credenziali.

## Non ancora provato

- Cancellazioni, cestino e ripristino sul canale reale.
- File grandi (centinaia di MB o più), memoria e tempi di upload e download.
- Cadute di rete provocate durante un upload: in questa prova ci sono stati solo cambi di stato spontanei.
- Due installazioni sullo stesso vault: il protocollo v1 non ha un lock distribuito.
- Il controllo delle copie a disponibilità sconosciuta: tutte e 4 erano già confermate disponibili.
- La UI desktop (#24) e la firma dei binari per gli utenti con Smart App Control attivo (#29).

## File oltre 2 GB a parti (5-6 dicembre 2026, #87)

Prova autorizzata dall'utente sullo stesso canale e sullo stesso archivio, con l'app desktop costruita in locale da `dev` (`44fa13b`) e il profilo di prova. Nessuna cancellazione.

- **File**: 2.202.009.600 byte di dati casuali (2.100 MiB), SHA-256 `6922d80cd03cf29554071d6c3ef45bffb3039f149230dd5d1cf342a72d04334c`.
- **Apertura**: il catalogo è migrato dallo schema 11 al 13 con copia in `backups`; controllo del canale pulito (testa 107, nessun orfano).
- **Invio**: trascinato nella finestra, in circa un'ora sulla linea dell'utente. Due parti, da 1.992.294.400 e 209.715.200 byte, ciascuna confermata con la sua ricevuta; evento `file_create_parts` applicato, testa a 108. Nessun errore né operazione incerta nel log. Il file è comparso «On the channel», con entrambe le parti disponibili e nessuna copia intera.
- **Download**: avviato con Scarica il giorno dopo, dopo lo spegnimento del PC; circa 7 minuti. Il file salvato in Download ha la stessa dimensione e lo stesso SHA-256 dell'originale.
- **Corretto dopo la prova**: durante il download il riquadro di avanzamento seguiva il contatore di TDLib della parte in corso («22,5 MB di 2 GB»), non l'intero file. Ora, mentre scarica una parte, il download comunica al trasporto i byte già ricomposti e la dimensione del file, e la barra somma il contatore della parte a quei byte (`transfer_progress::Frame`). Nell'invio la riga dei Trasferimenti sommava già le parti inviate.
