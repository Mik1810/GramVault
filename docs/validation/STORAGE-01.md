# STORAGE-01 — Recupero e conflitto tra due PC reali (11 dicembre 2026)

Prova manuale con Telegram reale, autorizzata dall'utente, sullo stesso account e da due macchine:

- **PC 1:** Windows, build desktop locale di `dev` (commit `7368a78`, catalogo schema 18).
- **PC 2:** VM Ubuntu in VirtualBox, GramVault 1.3.0 installato dal `.deb` della release (catalogo schema 15), cartella dati nuova e un accesso a Telegram separato.

Le due versioni hanno lo stesso formato dei documenti sul canale: la prova copre anche un archivio usato da due versioni diverse.

## Fase 1: ricostruzione su un PC nuovo

Sul PC 2, «Usa un canale che hai già» → canale dell'archivio di test → **Ricostruisci**. Nessun invio. Il catalogo ricostruito è stato copiato su Windows e confrontato in sola lettura con quello del PC 1:

| Confronto | Esito |
| --- | --- |
| Testa della storia (numero e hash), canale, motivo di sola lettura | identici |
| Elementi: 7 cartelle, 67 file, 2 nel cestino (77 righe) | identici |
| Versioni (70), contenuti con SHA-256 e dimensione (54) | identici |
| Documenti sul canale (53) e parti di file grandi (2) | identici |
| Catena delle 108 modifiche applicate, con hash e hash precedente | identica |

## Fase 2: conflitto tra due PC

Su un archivio usa e getta, «GramVault prova conflitto», creato dal PC 1 con «Nuovo archivio…» e ricostruito sul PC 2. Il conflitto è stato provocato senza bisogno di tempi precisi:

1. Sul PC 2 dialogo «Nuova cartella» con `Da VM`, non confermato.
2. VM in pausa da VirtualBox.
3. Sul PC 1 cartella `Da Windows`, confermata sul canale come modifica 1.
4. VM ripresa e dialogo confermato: il PC 2 ha preparato `Da VM` sulla stessa testa e l'ha inviata come modifica 1.

Invii su Telegram: un canale privato nuovo, il documento di avvio e due modifiche da circa 1 KB. Nessun file e nessuna cancellazione.

| Verifica | PC 1 (`dev`) | PC 2 (1.3.0) |
| --- | --- | --- |
| Conflitto rilevato da «Controlla il canale» | sì: sola lettura `event_fork`, «il canale ha due versioni diverse della stessa modifica» | sì, stesso motivo |
| La modifica confermata resta | `Da Windows`; quella dell'altro PC è registrata come `conflict` e non applicata | `Da VM` |
| Nuova cartella dopo il blocco | rifiutata con «L'archivio è in sola lettura», nessuna operazione creata, nessun invio | rifiutata, stesso messaggio |
| Dopo chiusura e riapertura | ancora in sola lettura, segnalato all'apertura dal controllo del canale | non provato |

L'archivio di prova resta in sola lettura: non esiste ancora un modo per risolvere il conflitto, come previsto dalla decisione v1 (nessun ramo scelto automaticamente).

## Osservazione

Con l'archivio aperto, nessuno dei due PC si è accorto da solo della modifica dell'altro. Per circa un minuto entrambi hanno mostrato solo la propria cartella come «Collegato». Il conflitto è emerso solo quando il canale è stato riletto, con «Controlla il canale», e lo sarebbe stato anche alla riapertura o a una riconnessione. Finché nessuno rilegge il canale, un PC può continuare a mostrare e a modificare una storia che l'altro ha già superato. Le modifiche successive di un PC in ritardo verranno comunque rilevate come conflitto alla lettura successiva, ma più tardi. Voce aperta come STORAGE-02.

## STORAGE-02: le modifiche dell'altro PC arrivano da sole

Stesso giorno, build locale di `dev` con il commit `e7cfa23` sul PC 1. Su un altro archivio usa e getta, «GramVault prova ascolto», creato dal PC 1 e ricostruito dal PC 2, il PC 2 ha creato una cartella e l'ha rinominata due volte. Sul PC 1 nessun comando: solo l'archivio aperto.

| Ora | Sul PC 1 | Esito |
| --- | --- | --- |
| 21:49:07 | rilettura `channel_recheck`, 0,4 s | applicata la modifica 1: cartella creata |
| 21:49:13 | rilettura `channel_recheck`, 0,4 s | applicata la modifica 2: prima rinomina |
| 21:49:33 | rilettura `channel_recheck`, 0,4 s | applicata la modifica 3: seconda rinomina |

Ogni modifica è comparsa da sola nell'elenco e nell'albero del PC 1, qualche secondo dopo, senza conflitti. I messaggi del PC 2 sono arrivati come previsto: nuovi e già inviati, quindi riconosciuti come attività di un altro dispositivo. Invii su Telegram: un canale nuovo, il documento di avvio e le tre modifiche, tutte dal PC 2 tranne l'avvio.

Osservazione: all'avvio il PC 1 aveva riaperto l'archivio del conflitto e mostrato il suo avviso rosso di sola lettura; l'avviso è rimasto sullo schermo mentre veniva creato il nuovo archivio e sembrava riferito a quello. Voce aperta come UI-04.
