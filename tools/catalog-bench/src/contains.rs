//! FEAT-01 input: search anywhere in a name. Compares a direct scan of the
//! folded search key with an FTS5 trigram index on the same key, on a
//! catalog with varied names. Local SQLite only: the catalog is generated
//! in a temporary folder and opened with the app's functions and pragmas.
use super::{Rng, generate_named, ms, open, percentiles};
use gramvault_domain::{LogicalName, search_key};
use rusqlite::{Connection, functions::FunctionFlags, params};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Words from several scripts; the first ones are much more frequent.
const VOCAB: [&str; 48] = [
    "fattura",
    "febbraio",
    "relazione",
    "report",
    "foto",
    "progetto",
    "appunti",
    "contratto",
    "bolletta",
    "preventivo",
    "verbale",
    "riunione",
    "tesi",
    "budget",
    "scansione",
    "ricevuta",
    "bilancio",
    "analisi",
    "manuale",
    "presentazione",
    "curriculum",
    "vacanze",
    "archivio",
    "backup",
    "invoice",
    "summary",
    "draft",
    "meeting",
    "holiday",
    "notes",
    "final",
    "copia",
    "Café",
    "Straße",
    "naïve",
    "Ñandú",
    "Crème brûlée",
    "фото",
    "отчёт",
    "Ελλάδα",
    "Αθήνα",
    "日本語",
    "資料",
    "写真",
    "München",
    "Zürich",
    "São Paulo",
    "Ångström",
];

const EXTENSIONS: [&str; 10] = [
    "pdf", "jpg", "docx", "png", "xlsx", "zip", "txt", "md", "mp4", "odt",
];

/// What a user may type, as typed: the query folds it like the catalog.
const TERMS: [(&str, &str); 13] = [
    ("a", "1 carattere"),
    ("fe", "2 caratteri"),
    ("pdf", "estensione frequente"),
    ("ttura", "dentro «fattura»"),
    ("bbraio", "dentro «febbraio»"),
    ("verbale", "parola intera"),
    ("STRASSE", "«Straße» piegata"),
    ("фото", "cirillico"),
    ("ΕΛΛΆΔΑ", "greco maiuscolo"),
    ("ångström", "parola rara"),
    ("2019", "anno"),
    ("12345", "cifre del contatore"),
    ("zzq", "assente"),
];

const SCAN: &str = "SELECT n.node_id, n.name FROM nodes n \
     WHERE n.vault_id=?1 AND n.deleted_at IS NULL AND n.parent_id IS NOT NULL \
     AND instr(n.search_key, ?2) > 0 \
     ORDER BY n.search_key, n.name_key, n.node_id LIMIT 200";
const COUNT: &str = "SELECT count(*) FROM nodes n \
     WHERE n.vault_id=?1 AND n.deleted_at IS NULL AND n.parent_id IS NOT NULL \
     AND instr(n.search_key, ?2) > 0";
// CROSS JOIN keeps the FTS table as the outer loop.
const FTS: &str = "SELECT n.node_id, n.name FROM bench_fts CROSS JOIN nodes n \
     ON n.rowid=bench_fts.rowid \
     WHERE bench_fts MATCH ?2 AND n.vault_id=?1 AND n.deleted_at IS NULL \
     AND n.parent_id IS NOT NULL \
     ORDER BY n.search_key, n.name_key, n.node_id LIMIT 200";
const RENAME: &str = "UPDATE nodes SET name=?1, name_key=gv_name_key(?1), \
     revision=revision+1 WHERE vault_id=?2 AND node_id=?3";

fn skewed(rng: &mut Rng, len: usize) -> usize {
    let bound = rng.next() % len as u64;
    (rng.next() % (bound + 1)) as usize
}

fn varied_name(rng: &mut Rng, index: u64) -> LogicalName {
    let mut name = String::new();
    for word in 0..1 + rng.next() % 3 {
        if word > 0 {
            name.push(' ');
        }
        name.push_str(VOCAB[skewed(rng, VOCAB.len())]);
    }
    if rng.next().is_multiple_of(2) {
        name.push_str(&format!(" {}", 2015 + rng.next() % 12));
    }
    let extension = EXTENSIONS[skewed(rng, EXTENSIONS.len())];
    LogicalName::new(format!("{name} {index:06}.{extension}")).expect("valid generated name")
}

/// A connection like the app's: same functions, WAL, synchronous FULL and
/// an untrusted schema.
fn connect(db: &Path) -> Connection {
    let conn = Connection::open(db).unwrap();
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    conn.create_scalar_function("gv_name_key", 1, flags, |ctx| {
        let text: String = ctx.get(0)?;
        LogicalName::new(text)
            .map(|name| name.key().as_str().to_owned())
            .map_err(|error| rusqlite::Error::UserFunctionError(Box::new(error)))
    })
    .unwrap();
    conn.create_scalar_function("gv_search_key", 1, flags, |ctx| {
        let name: Option<String> = ctx.get(0)?;
        Ok(name.as_deref().map(search_key::fold))
    })
    .unwrap();
    conn.create_scalar_function("gv_extension", 1, flags, |ctx| {
        let key: String = ctx.get(0)?;
        Ok(match key.rfind('.') {
            Some(dot) if dot > 0 => key[dot + 1..].to_owned(),
            _ => String::new(),
        })
    })
    .unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    conn.pragma_update(None, "trusted_schema", false).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    conn.pragma_update(None, "synchronous", "FULL").unwrap();
    conn
}

/// Rows of the first page, as (node, name).
fn page(conn: &Connection, sql: &str, vault: &[u8], term: &str) -> Vec<(Vec<u8>, String)> {
    let mut statement = conn.prepare_cached(sql).unwrap();
    statement
        .query_map(params![vault, term], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn timed(runs: usize, mut work: impl FnMut() -> usize) -> (usize, Duration, [Duration; 3]) {
    let start = Instant::now();
    let rows = work();
    let cold = start.elapsed();
    let samples = (0..runs)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed()
        })
        .collect();
    let (_, p50, p95, p99) = percentiles(samples);
    (rows, cold, [p50, p95, p99])
}

fn plan(conn: &Connection, sql: &str, vault: &[u8], term: &str) -> String {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let steps: Vec<String> = statement
        .query_map(params![vault, term], |row| row.get(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    steps.join("; ")
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Bytes in use after a checkpoint, without free pages.
fn used_bytes(conn: &Connection) -> u64 {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .unwrap();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |row| row.get(0))
        .unwrap();
    let free: i64 = conn
        .query_row("PRAGMA freelist_count", [], |row| row.get(0))
        .unwrap();
    let size: i64 = conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    ((pages - free) * size) as u64
}

fn object_bytes(conn: &Connection, pattern: &str) -> u64 {
    conn.query_row(
        "SELECT coalesce(sum(pgsize), 0) FROM dbstat WHERE name LIKE ?1",
        [pattern],
        |row| row.get::<_, i64>(0),
    )
    .unwrap() as u64
}

fn renames(
    conn: &Connection,
    vault: &[u8],
    targets: &[(Vec<u8>, String)],
    tag: &str,
) -> rusqlite::Result<Vec<Duration>> {
    let mut samples = Vec::with_capacity(targets.len());
    for (index, (node, name)) in targets.iter().enumerate() {
        let renamed = format!("{tag} {index:04} {name}");
        let start = Instant::now();
        conn.execute(RENAME, params![renamed, vault, node])?;
        samples.push(start.elapsed());
    }
    Ok(samples)
}

fn rename_row(label: &str, samples: Vec<Duration>) {
    let (_, p50, p95, p99) = percentiles(samples);
    println!("| {label} | {} | {} | {} |", ms(p50), ms(p95), ms(p99));
}

struct Measured {
    term: &'static str,
    kind: &'static str,
    matches: i64,
    scan: (usize, Duration, [Duration; 3]),
}

/// Returns true when every FTS page equals the scan page and the index
/// passes its integrity check after the renames.
pub async fn run(nodes: u64, seed: u64, dir: &Path, runs: usize) -> bool {
    let catalog = open(&dir.join("source"));
    let started = Instant::now();
    let data = generate_named(&catalog.handle(), nodes, seed, varied_name).await;
    let generated = started.elapsed();
    catalog.close().unwrap();
    let conn = connect(&dir.join("source/catalog.sqlite3"));
    let vault: Vec<u8> = conn
        .query_row("SELECT vault_id FROM vaults", [], |row| row.get(0))
        .unwrap();
    let before = used_bytes(&conn);
    println!(
        "## Ricerca nel nome: {} nodi (seed {seed})\n\nGenerazione {:.1} s. Catalogo {:.1} MiB in uso: tabella dei nodi {:.1} MiB, indice di ricerca per prefisso {:.1} MiB.\n",
        data.nodes,
        generated.as_secs_f64(),
        mib(before),
        mib(object_bytes(&conn, "nodes")),
        mib(object_bytes(&conn, "ix_nodes_search")),
    );
    println!(
        "Piano della ricerca diretta: {}.\n",
        plan(&conn, SCAN, &vault, "fattura")
    );

    let mut measured = Vec::new();
    for (input, kind) in TERMS {
        let term = search_key::fold(input);
        let matches: i64 = conn
            .query_row(COUNT, params![vault, term], |row| row.get(0))
            .unwrap();
        let scan = timed(runs, || page(&conn, SCAN, &vault, &term).len());
        measured.push(Measured {
            term: input,
            kind,
            matches,
            scan,
        });
    }

    // Renames before the index exists, then the same number with triggers.
    let targets: Vec<(Vec<u8>, String)> = {
        let mut statement = conn
            .prepare(
                "SELECT node_id, name FROM nodes WHERE vault_id=?1 AND kind='file' \
                 AND deleted_at IS NULL ORDER BY rowid DESC LIMIT 500",
            )
            .unwrap();
        statement
            .query_map([&vault], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let plain = renames(&conn, &vault, &targets, "rinomina").unwrap();

    let start = Instant::now();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE bench_fts USING fts5(search_key, content='nodes', \
         content_rowid='rowid', tokenize='trigram case_sensitive 1');
         INSERT INTO bench_fts(bench_fts) VALUES('rebuild');",
    )
    .unwrap();
    let built = start.elapsed();
    let after = used_bytes(&conn);
    let fts_bytes = object_bytes(&conn, "bench_fts%");
    println!(
        "Indice FTS5 trigram su `search_key`: creazione su catalogo esistente {:.2} s, {:.1} MiB ({:.0}% del catalogo prima dell'indice). Catalogo dopo: {:.1} MiB.\n",
        built.as_secs_f64(),
        mib(fts_bytes),
        fts_bytes as f64 * 100.0 / before as f64,
        mib(after),
    );
    println!(
        "Piano con FTS5: {}.\n",
        plan(&conn, FTS, &vault, "\"fattura\"")
    );

    println!(
        "| Termine | Tipo | Corrispondenze | Prima pagina | Diretta fredda ms | p50 | p95 | p99 | FTS5 fredda ms | p50 | p95 | p99 | Stesse righe |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    let mut equal = true;
    for item in &measured {
        let term = search_key::fold(item.term);
        let (rows, cold, [p50, p95, p99]) = item.scan;
        let fts = if term.chars().count() >= 3 {
            let phrase = format!("\"{}\"", term.replace('"', "\"\""));
            // Compare with a scan of the same state: the renames above
            // changed names after the timed scans.
            let same = page(&conn, FTS, &vault, &phrase) == page(&conn, SCAN, &vault, &term);
            equal &= same;
            let (_, cold, [p50, p95, p99]) =
                timed(runs, || page(&conn, FTS, &vault, &phrase).len());
            format!(
                "{} | {} | {} | {} | {}",
                ms(cold),
                ms(p50),
                ms(p95),
                ms(p99),
                if same { "sì" } else { "**no**" }
            )
        } else {
            "— | — | — | — | non indicizzato".to_owned()
        };
        println!(
            "| `{}` | {} | {} | {rows} | {} | {} | {} | {} | {fts} |",
            item.term,
            item.kind,
            item.matches,
            ms(cold),
            ms(p50),
            ms(p95),
            ms(p99),
        );
    }

    conn.execute_batch(
        "CREATE TRIGGER bench_fts_ai AFTER INSERT ON nodes BEGIN
           INSERT INTO bench_fts(rowid, search_key) VALUES (new.rowid, new.search_key);
         END;
         CREATE TRIGGER bench_fts_ad AFTER DELETE ON nodes BEGIN
           INSERT INTO bench_fts(bench_fts, rowid, search_key) VALUES ('delete', old.rowid, old.search_key);
         END;
         CREATE TRIGGER bench_fts_au AFTER UPDATE OF name ON nodes BEGIN
           INSERT INTO bench_fts(bench_fts, rowid, search_key) VALUES ('delete', old.rowid, old.search_key);
           INSERT INTO bench_fts(rowid, search_key) VALUES (new.rowid, new.search_key);
         END;",
    )
    .unwrap();
    let indexed = match renames(&conn, &vault, &targets, "rinomina-fts") {
        Ok(samples) => samples,
        Err(error) => {
            println!(
                "\nCon `trusted_schema=OFF`, come nell'app, i trigger non possono scrivere nell'indice: {error}. Le rinomine seguenti usano `trusted_schema=ON`."
            );
            conn.pragma_update(None, "trusted_schema", true).unwrap();
            renames(&conn, &vault, &targets, "rinomina-fts").unwrap()
        }
    };
    let intact = conn
        .execute(
            "INSERT INTO bench_fts(bench_fts, rank) VALUES('integrity-check', 1)",
            [],
        )
        .is_ok();
    println!(
        "\n| Rinomina ({} file, una transazione ciascuna) | p50 ms | p95 ms | p99 ms |",
        targets.len()
    );
    println!("| --- | --- | --- | --- |");
    rename_row("senza indice FTS5", plain);
    rename_row("con i trigger dell'indice FTS5", indexed);
    println!(
        "\nControllo di integrità dell'indice dopo le rinomine: {}.",
        if intact { "superato" } else { "**fallito**" }
    );
    if let Some(kib) = super::stage::peak_rss_kib() {
        println!("RSS di picco del processo: {:.1} MiB.", kib as f64 / 1024.0);
    }
    equal && intact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_index_finds_the_same_first_pages_and_follows_renames() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run(2_000, 7, dir.path(), 2).await);
    }

    #[test]
    fn varied_names_are_valid_and_repeat_the_first_words_more() {
        let mut rng = Rng(3);
        let names: Vec<_> = (0..2_000).map(|i| varied_name(&mut rng, i)).collect();
        let count = |word: &str| names.iter().filter(|n| n.as_str().contains(word)).count();
        assert!(count("fattura") > 5 * count("Ångström").max(1));
    }
}
