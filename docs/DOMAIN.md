# Dominio v1 — GV-06 / issue #7

Il crate gramvault-domain definisce identità, policy dei nomi, proiezione dei nodi e precondizioni delle mutazioni. Non accede a SQLite, TDLib, filesystem o UI. Le implementazioni di catalogo e commit rimangono nelle relative issue.

## Identità e revisioni

VaultId, NodeId, BlobId, VersionId, OperationId, EventId e WriterId sono tipi distinti, senza conversioni implicite fra ruoli. Accettano UUID non nil/non max; from_bytes/into_bytes espongono 16 byte per SQLite, serde e Display usano soltanto la forma testuale canonica lowercase con trattini. Hash256 conserva 32 byte ed espone 64 cifre hex lowercase. Non usa float per rappresentare identità.

Revision inizia da 1, termina a i64::MAX e rifiuta zero, float e overflow. Ogni modifica a un nodo esistente richiede la revisione attesa. La validazione restituisce la revisione successiva; creazione figli non modifica la revisione del parent. Il test compile_fail impedisce di assegnare un VaultId a un NodeId.

## Nomi e normalizzazione

LogicalName conserva la grafia originale e calcola NameKey come NFC(lowercase(NFC(nome))). Il limite predefinito di 255 riguarda i byte UTF-8 originali, non il numero di caratteri o la lunghezza della chiave. Nome vuoto, punto/doppio punto, slash, backslash e controlli sono rifiutati. Spazi, nomi DOS e caratteri come ? possono esistere logicamente: la policy non replica il filesystem Windows.

normalization_version=1 fissa unicode-normalization =0.1.25, tabelle NFC Unicode 17.0.0, str::to_lowercase di Rust 1.99.1 con tabelle Unicode 17.0.0. Assert a compile time bloccano la compilazione se cambiano le versioni delle tabelle. Il lowercase è quello della stringa, con sigma finale contestuale; non è case folding completo né conversione dipendente dalla lingua. Le fixture distinguono Straße/STRASSE e σ/ς e includono forme NFC equivalenti, İ, caratteri fullwidth, legature e nomi non latini.

Un aggiornamento Rust o della libreria deve preservare queste tabelle e fixture. Una semantica diversa richiede una decisione di migrazione/versionamento esplicita; aggiornare soltanto il lockfile non basta. NameKey va indicizzata con confronto BINARY, non NOCASE di SQLite. Nessun indice è ancora implementato in questa issue.

Fonti: [NFC della libreria adottata](https://docs.rs/unicode-normalization/0.1.25/unicode_normalization/), [lowercase Rust](https://doc.rust-lang.org/std/primitive.str.html#method.to_lowercase). Fixture: tests/fixtures/domain/names-v1.json.

## ExportPath

ExportPath è un intento relativo costituito da componenti controllati, distinto dal nome logico e da un path assoluto del PC. La policy di export Windows rifiuta caratteri riservati, punto/spazio finale e device DOS, anche con estensione o cifre superscript supportate. Non rinomina o sanitizza silenziosamente i file.

La UI/platform sceglierà la destinazione assoluta e gestirà lunghezza del path, containment, reparse point/symlink, collisioni, policy overwrite e I/O. Questo tipo non promette di mettere in sicurezza da solo un export sul disco. La policy è intenzionalmente conservativa; non replica tutta la risoluzione dei nomi Win32. [Regole Microsoft](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file).

## Validazione dell'albero

TreeView legge una proiezione coerente del catalogo. node risolve un ID; children restituisce un iteratore fallibile di figli attivi e cestinati. active_name_owner può essere implementato mediante il futuro indice univoco del catalogo; il default scorre soltanto i figli. L'adattatore deve mantenere lo stesso snapshot durante la validazione.

commands::validate controlla vault, root designata, stato attivo/cestino, parent cartella, nomi unici e revisione. Il cammino del parent viene risalito fino alla root con rilevamento cicli; root a profondità 0. Per move/restore si visita anche il sottoalbero, inclusi i nodi cestinati: nuova profondità + altezza deve essere <= max_depth, predefinito 256. Il DFS è iterativo, non carica l'intero catalogo e usa memoria di attraversamento O(profondità); il tempo è O(nodi del sottoalbero + profondità), oltre al controllo del nome. La memoria interna dell'adattatore dipende dalla sua implementazione e deve restare limitata. Nessuna cache di altezza viene assunta.

La root non può essere rinominata, spostata, cestinata, ripristinata o trattata come file. Trash di una directory con figli attivi viene rifiutato: i job futuri devono procedere dal basso in alto. Restore richiede parent attivo e nome libero; il job procederà dall'alto in basso. Errori del catalogo e stream malformati non diventano approvazioni.

ValidatedCommand conserva comando e revisione risultante, ma non modifica dati, non riserva il nome e non autorizza scritture remote. Il committer futuro deve rivalidare nella transazione del catalogo: nessuna validazione separata evita da sola una race. Unicità persistente delle versioni, deduplica, idempotenza delle operazioni e applicazione atomica appartengono a catalogo/outbox/reducer (#8, #10, #12).

Gli errori sono varianti con campi e code() stabile. Display emette soltanto il codice; traduzione, presentazione e path assoluti restano fuori dal dominio.

## Confine col protocollo

gramvault-protocol::domain converte esplicitamente ID di ruolo, digest, nomi e revisioni. I byte wire restano identici: la conversione del nome conserva la grafia originale e aggiunge soltanto la chiave nel dominio. Un WireInt zero non può diventare Revision. Le fixture v1 congelate restano invariate; il ruolo degli ID viene assegnato nel campo del comando/dato, non dedotto dal testo UUID.
