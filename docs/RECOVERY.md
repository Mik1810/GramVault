# Procedure di recupero

> **Stato**: i meccanismi descritti sono implementati e verificati offline (riferimenti tra parentesi). Le azioni dall'interfaccia e le prove sul canale reale sono ancora da fare. Nessuna procedura cancella messaggi dal canale.

## 1. Riavvio normale

All'avvio GramVault ricostruisce la coda dei lavori dal catalogo (GV-15) e riprende i job di cartelle in corso (GV-17). Poi esegue la riconciliazione (GV-21): risolve gli invii incerti, legge la parte nuova della history e applica gli eventi confermati ma non ancora applicati. Non serve fare niente: le operazioni in attesa ripartono da sole.

## 2. Invio dall'esito incerto

Se un invio è partito ma la risposta non è arrivata, l'operazione resta **incerta**. GramVault cerca la ricevuta confermata nella history; se la trova, completa l'operazione con lo stesso identificativo. Finché non la trova:
- non invia un secondo documento;
- non assegna nuove modifiche al registro;
- la riconciliazione riprova a ogni avvio o riconnessione.

Se l'esito resta incerto, puoi annullare l'operazione: un eventuale documento già pubblicato resta tracciato come orfano e non viene cancellato.

## 3. Catalogo perso o danneggiato

1. Chiudi GramVault su tutti i PC.
2. Avvia il restore in una cartella nuova (GV-20). Il punto di partenza è il riferimento portabile, se lo hai salvato, oppure la scansione del canale.
3. GramVault verifica il bootstrap e l'ultimo checkpoint completo, poi riproduce gli eventi successivi. Un checkpoint corrotto viene scartato in favore del precedente; senza checkpoint validi riparte dal bootstrap.
4. Il catalogo ripristinato si apre **in sola lettura**. Leggi il report: head, eventuali buchi, copie mancanti.
5. La pubblicazione del catalogo ripristinato al posto del vecchio avviene solo a catalogo chiuso e conserva il precedente come backup.

## 4. Sessione Telegram persa

Una sessione revocata, un logout o un cambio di account fermano tutti i lavori (`StopJobs`, GV-15). Coda e catalogo restano intatti. Dopo un nuovo accesso con lo stesso account e lo stesso canale, la riconciliazione riprende da dove si era fermata. Un archivio irraggiungibile non viene mai trattato come vuoto.

## 5. File cancellato da Telegram

Una cancellazione permanente segna la copia del file come **mancante** (GV-21). Una rimozione solo dalla cache locale di Telegram non cambia nulla. Il file resta nel catalogo con il suo stato: aprirlo o esportarlo segnala l'errore e non mostra mai byte non verificati. Se hai un export precedente, recupera il file da lì e reimportalo.

## 6. Spostare il writer su un altro PC

1. Sul PC vecchio attendi la fine delle operazioni in attesa, poi chiudi GramVault.
2. Sul PC nuovo accedi con lo stesso account, seleziona lo stesso canale ed esegui il restore (procedura 3).
3. Il catalogo ripristinato è in sola lettura. Riabilita la scrittura solo dopo aver controllato che la head sia quella attesa e dopo aver dichiarato che il PC vecchio è spento. Il protocollo non può impedire da solo due writer contemporanei.

## Report di recupero

Il report della riconciliazione e del restore (GV-21, GV-20) separa queste informazioni:
- head coerente;
- perimetro della history letta;
- copie raggiungibili, mancanti, inaccessibili o sconosciute;
- file verificati per hash e file non ancora verificati;
- operazioni in attesa;
- dati orfani;
- eventi non risolti.
