# Stato consolidato di GramVault

Aggiornato il 6 novembre 2026 per il blocco GV-09. Questa pagina distingue implementazione verificata e funzioni ancora da realizzare; PLAN.md rimane il piano del prodotto completo. Le evidenze CI e di promozione sono collegate nelle issue.

## Lavoro integrato su main

| Issue | Consegna | Evidenze |
| --- | --- | --- |
| #1 | Perimetro e decisioni v1 | docs/validation/GV-00.md, PR #31 |
| #2 | Toolchain, TDLib e smoke Windows | docs/validation/GV-01.md, PR #32–33 |
| #3 | Workspace, configurazione, isolamento e lock | docs/validation/GV-02.md, PR #34 |
| #4 | Adattatore JSON TDLib ordinato | docs/validation/GV-03.md, PR #35 |
| #6 | Spike reale invio/download e lifecycle | docs/validation/GV-05.md, PR #38 |
| #7 | Identità di dominio, nomi Unicode v1 e precondizioni dell'albero | docs/validation/GV-06.md |
| #8 | Catalog actor SQLite, 15 tabelle, backup e migrazioni verificate | docs/validation/GV-07.md |
| #9 | Navigazione paginata, prefissi Unicode, cursori e breadcrumb | docs/validation/GV-08.md, PR #44 |
| #11 | Formato remoto v1, parser e fixture | docs/validation/GV-10.md, PR #39 inclusa in #38 |

La PR #37 contiene autenticazione, profili DPAPI e selezione canale. È stata unita alla catena di lavoro e poi inclusa su main dalla PR #38. La PR #40 con il README del prodotto è preservata. La PR #36 integra palette e sincronizzazione delle label.

Le PR precedenti #34, #35 e #37 erano state unite in branch intermedi: il merge #38, commit 7badfe43ce102ca80806a8d5ee5ae88f1e9e3317, porta su main l'intera implementazione e il protocollo #39.

Issue #1–4, #6–9 e #11 chiuse; #5 rimane aperta per i requisiti elencati sotto. I dieci branch remoti superati e i relativi branch locali sono stati rimossi dopo verifica di inclusione o equivalenza del merge. Dopo il consolidamento è stato creato dev: i branch persistenti sono main e dev. Un bundle Git di recupero e le copie di lavoro sono conservati localmente sotto .local/consolidation-20261106; i worktree storici sono detached, con i file preservati.

Procedura corrente: [sviluppo WSL e promozione dev → main](DEVELOPMENT_WORKFLOW.md), con tre skill locali per sviluppo, attese e merge.

## Verifiche

- Head consolidata 4a4b305: [Workspace checks](https://github.com/Mik1810/GramVault/actions/runs/42279957040) Linux e Windows passati; [smoke nativo Windows](https://github.com/Mik1810/GramVault/actions/runs/42279957453) passato, riutilizzando TDLib in cache.
- Prova personale autorizzata: due documenti sintetici, 65.536 e 4.194.304 byte; conferme finali, ricerca server, download SHA-256, riavvio, cache e perdita rete osservata. Entrambe le probe eliminate; logout, rimozione chiave protetta, copia temporanea delle credenziali rimossa e Sandbox fermata. Nessun vault inizializzato. Resoconto GV-05.
- Protocollo: schema wire, caption, hashing dei byte originali, limiti e checkpoint streaming con fixture; non è ancora un reducer o un restore dal canale. Resoconto GV-10.

## Requisiti ancora aperti

- **Blocco corrente #10:** intenzioni durabili, transizioni separate di operazione/trasferimento/outbox, byte evento immutabili, dipendenze/revisioni e recovery dopo terminazione del processo. [Contratto](OPERATIONS.md), [verifiche](validation/GV-09.md); evidenze di CI/promozione nella issue. Nessun effetto Telegram eseguito.

- **#5 autenticazione/selezione:** flusso personale e selezione verificati; mancano validazione dei byte bootstrap durante la scansione (#20) e collegamento StopJobs a job reali (#16). La issue resta aperta.
- Il protocollo mantiene tipi wire indipendenti dalle intenzioni locali, con conversioni esplicite al dominio. I servizi della #10 non costituiscono ancora un runner di invii o un reducer.
- **#12–29:** reducer, trasferimenti, recupero, interfaccia e release restano da implementare secondo le rispettive specifiche.
- **#30:** backlog di estensioni, esterno alla prima release.

La CLI diagnostica è utilizzabile dagli sviluppatori; non è ancora il gestore dei file dell'utente. apps/desktop non è una GUI funzionante. Non sono stati anticipati o applicati i cambiamenti operativi proposti nel report sulle prestazioni.

## Documenti e dati locali

docs/issues conserva le specifiche originali delle 30 issue; lo stato corrente è su GitHub. Le copie di lavoro obsolete sono state preservate prima della pulizia sotto .local/consolidation-20261106. Le prove personali, le credenziali e gli artefatti locali non sono pubblicati nel repository.
