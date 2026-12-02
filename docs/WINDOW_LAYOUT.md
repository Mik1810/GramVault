# Finestra che si adatta — studio di Esplora file (#53)

Riferimento per la #53: come Esplora file di Windows 11 si comporta quando la finestra si restringe, misurato il 1 dicembre 2026, e cosa ne segue per GramVault. Le misure sono in **px logici** (px CSS nel WebView), cioè px fisici divisi per la scala di Windows; la prova è stata fatta con la scala al 125%, restringendo una finestra di Esplora file dal bordo destro e misurando a ogni passo con `GetWindowRect` e `GetDpiForWindow`.

## Cosa fa Esplora file

| Larghezza | Barra dei comandi | Percorso e ricerca | Elenco | Laterale e Dettagli |
|---|---|---|---|---|
| a schermo intero (~1536) | Nuovo · 6 icone · Ordina · Visualizza · «…» · Dettagli | percorso intero; ricerca larga | colonne a larghezza fissa, spazio vuoto a destra | laterale fissa; Dettagli ~300 a destra |
| 850 | uguale | i primi pezzi del percorso vanno in «…» | tutte le colonne | — |
| 790 | **Visualizza** passa nel «…» | un pezzo in meno | l'ultima colonna è tagliata, **scorrimento orizzontale dentro l'elenco** | laterale invariata |
| 673–682 | **Ordina** passa nel «…» | solo la cartella corrente; ricerca stretta, segnaposto tagliato | Nome e parte di Tipo; con Dettagli aperto solo Nome | laterale invariata; **Dettagli compare da ~680** |
| 430 | Rinomina, Condividi, Elimina passano nel «…» uno alla volta | percorso tagliato a metà; ricerca ridotta alla lente | solo Nome | laterale invariata |
| 210 | anche **Nuovo** passa nel «…» | solo Indietro, Avanti, Su | Nome tagliato | laterale **tagliata**, si vedono solo le icone |
| 161 (minima) | restano solo «…» e Dettagli | solo Indietro, Avanti, Su | Nome tagliato | laterale assente; schede scorrevoli con ◂ ▸ |

### Regole che se ne ricavano

1. **Comandi: escono interi, uno alla volta, da destra verso sinistra.** Un comando non viene mai accorciato («Esport…»): o sta intero nella barra o è nel menu «…». Non c'è il passaggio di tutta la barra a sole icone.
2. **Icone sempre senza etichetta per le azioni brevi.** Taglia, Copia, Incolla, Rinomina, Condividi ed Elimina sono solo icone anche a schermo intero, con tooltip e nome accessibile. L'etichetta resta dove il verbo non è ovvio dall'icona: Nuovo, Ordina, Visualizza, Dettagli.
3. **Il «…» c'è sempre.** In cima mostra i comandi usciti dalla barra, nello stesso ordine e con icona ed etichetta; quelli disattivati restano lì, in grigio. Sotto una riga di separazione ci sono le voci che vivono solo nel menu. Il menu può uscire dai bordi della finestra.
4. **Dettagli è l'ultimo comando a restare** in barra, sempre con l'etichetta, a destra, separato dagli altri.
5. **Il riquadro Dettagli non si chiude da solo: si nasconde.** Il pulsante resta acceso; sotto ~680 px il riquadro non c'è, sopra torna. Largo circa 300 px, a destra.
6. **Le colonne non si stringono.** Hanno larghezza fissa; quando lo spazio manca l'elenco scorre in orizzontale al suo interno, mai la finestra.
7. **La barra laterale ha larghezza fissa** (regolabile trascinando il bordo) e cede spazio solo all'ultimo: sotto ~210 px viene tagliata, poi sparisce.
8. **Percorso: si tolgono i pezzi da sinistra**, raccolti in un «…»; resta sempre la cartella corrente.
9. **Ricerca:** si accorcia prima del percorso, fino alla sola lente.
10. **Testi tagliati:** nei nomi dell'elenco, nella laterale e nel percorso Esplora file taglia senza «…»; nel riquadro Dettagli le etichette usano «…» («Posizione del…»).

## Cosa fa GramVault (1 dicembre 2026)

| Prima | Ora |
|---|---|
| Comandi con etichetta, tagliati quando manca spazio («Esport…»). | `Commands` (`frontend/Overflow.tsx`) misura la barra e sposta i comandi in eccesso, interi e da destra, nel menu «…» dopo l'ultimo visibile, con icona ed etichetta; i disattivati restano in grigio (regole 1, 3). Rinomina ed Elimina sono solo icone, con tooltip e nome accessibile (regola 2). Dettagli resta sempre a destra con l'etichetta (regola 4). |
| «Dettagli» si nascondeva sotto 900 px: al 125% non compariva mai. | Dettagli resta a ogni larghezza: con la finestra minima di 720 px all'elenco restano 240 px, più dei ~190 che Esplora file gli lascia alla soglia (regola 5). |
| Sotto 900 px la laterale passava da 220 a 180 px. | Larghezza fissa di 220 px (regola 7). Il bordo trascinabile resta da valutare. |
| La colonna Nome era al 36% e le altre si stringevano. | Tipo, Dimensione, data e Copia hanno la larghezza minima che contiene il loro valore più lungo e l'intestazione con la freccia d'ordinamento, misurata col font della finestra (`columnWidths` in `Explorer.tsx`); nulla va a capo né viene tagliato. Nome prende il resto (diversamente da Esplora file, per mostrare più nome) e, sotto 160 px per Nome, l'elenco scorre in orizzontale (regola 6). |
| Percorso con tutti i pezzi. | Le prime cartelle vanno in un «…» che apre il loro elenco; la cartella corrente resta e si accorcia con «…» (regola 8). |
| Finestra minima 720×460. | Invariata: tutte le regole sopra valgono fino a lì. |

Verificato il 1 dicembre alle scale 125, 150 e 175% con Impostazioni, schermata d'avvio, menu e rinomina: [esiti in VALIDATION.md](VALIDATION.md#finestra-che-si-adatta-53). Il testo ingrandito di Windows (Accessibilità) non è richiesto per la v1.
