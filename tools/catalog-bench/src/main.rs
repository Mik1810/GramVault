//! Local catalog benchmark (#27). Generates a deterministic catalog from a
//! seed and reports p50/p95/p99 for paged listing, prefix search and
//! breadcrumb, plus checkpoint snapshot and restore cost. Local SQLite only:
//! no network, no Telegram, no rendering.
//!
//!     cargo run --release -p gramvault-catalog-bench -- <nodes> [seed] [dir]
//!     cargo run --release -p gramvault-catalog-bench -- replay [events] [cadence]
//!     cargo run --release -p gramvault-catalog-bench -- stage [MiB] [dir]
//!     cargo run --release -p gramvault-catalog-bench -- contains [nodes] [seed]
mod contains;
mod stage;
use gramvault_catalog::{
    Catalog, CatalogHandle, CatalogOptions, FileMetadata, VaultSeed,
    queries::{SortKey, children::ChildrenQuery, search::SearchQuery},
};
use gramvault_domain::{
    BlobId, Hash256, LogicalName, NodeId, VaultId, VaultPolicy, VersionId, WriterId,
};
use gramvault_platform::lock::WriterLock;
use gramvault_protocol::scalars::Timestamp;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// Deterministic generator (SplitMix64): the same seed builds the same tree.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn id(&mut self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.next().to_le_bytes());
        bytes[8..].copy_from_slice(&self.next().to_le_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        bytes
    }
}

const WORDS: [&str; 8] = [
    "Relazione",
    "Café",
    "фото",
    "日本語",
    "Ñandú",
    "report",
    "Ελλάδα",
    "naïve",
];

fn name(rng: &mut Rng, index: u64) -> LogicalName {
    let word = WORDS[(rng.next() % WORDS.len() as u64) as usize];
    LogicalName::new(format!("{word} {index:07}")).expect("valid generated name")
}

pub struct Dataset {
    pub seed: VaultSeed,
    pub wide: NodeId,
    pub deepest: NodeId,
    pub nodes: u64,
}

async fn generate(handle: &CatalogHandle, nodes: u64, seed: u64) -> Dataset {
    generate_named(handle, nodes, seed, name).await
}

/// The tree of [generate], with names chosen by `name`. Every name must be
/// unique for its counter, as two entries of a folder may get any pair.
async fn generate_named(
    handle: &CatalogHandle,
    nodes: u64,
    seed: u64,
    name: fn(&mut Rng, u64) -> LogicalName,
) -> Dataset {
    let mut rng = Rng(seed);
    let vault = VaultSeed {
        vault_id: VaultId::from_bytes(rng.id()).unwrap(),
        account_id: 1,
        chat_id: -100_000_000_001,
        root_id: NodeId::from_bytes(rng.id()).unwrap(),
        writer_id: WriterId::from_bytes(rng.id()).unwrap(),
        genesis_hash: Hash256::from_bytes([7; 32]),
        policy: VaultPolicy::default(),
        recipient_sha256: None,
    };
    handle.create_local_vault(vault.clone()).await.unwrap();
    let created_at = Timestamp::parse("2026-11-27T00:00:00Z").unwrap();
    let mut made = 1_u64;
    let mut counter = 0_u64;
    let dir = |rng: &mut Rng, parent: NodeId, counter: &mut u64| {
        *counter += 1;
        (
            NodeId::from_bytes(rng.id()).unwrap(),
            parent,
            name(rng, *counter),
        )
    };
    // A chain at the maximum depth (root is depth 0).
    let mut parent = vault.root_id;
    for _ in 0..255.min(nodes / 4) {
        let (id, p, n) = dir(&mut rng, parent, &mut counter);
        handle
            .materialize_directory(vault.vault_id, id, p, n)
            .await
            .unwrap();
        parent = id;
        made += 1;
    }
    let deepest = parent;
    // One very wide folder: up to 100k children, half of a small dataset.
    let (wide, p, n) = dir(&mut rng, vault.root_id, &mut counter);
    handle
        .materialize_directory(vault.vault_id, wide, p, n)
        .await
        .unwrap();
    made += 1;
    let wide_children = (nodes / 2).min(100_000);
    let file = |rng: &mut Rng, parent: NodeId, counter: &mut u64| {
        *counter += 1;
        let mut sha = [0_u8; 32];
        sha[..8].copy_from_slice(&counter.to_le_bytes());
        sha[8..16].copy_from_slice(&rng.next().to_le_bytes());
        FileMetadata {
            vault_id: vault.vault_id,
            node_id: NodeId::from_bytes(rng.id()).unwrap(),
            parent_id: parent,
            name: name(rng, *counter),
            version_id: VersionId::from_bytes(rng.id()).unwrap(),
            blob_id: BlobId::from_bytes(rng.id()).unwrap(),
            sha256: Hash256::from_bytes(sha),
            size: rng.next() % (64 << 20),
            created_at: created_at.clone(),
        }
    };
    for _ in 0..wide_children {
        handle
            .materialize_file(file(&mut rng, wide, &mut counter))
            .await
            .unwrap();
        made += 1;
    }
    // The rest: folders of about 50 entries, one level in five a subfolder.
    let mut folders = vec![vault.root_id];
    while made < nodes {
        let parent = folders[(rng.next() % folders.len() as u64) as usize];
        if rng.next().is_multiple_of(5) {
            let (id, p, n) = dir(&mut rng, parent, &mut counter);
            handle
                .materialize_directory(vault.vault_id, id, p, n)
                .await
                .unwrap();
            folders.push(id);
        } else {
            handle
                .materialize_file(file(&mut rng, parent, &mut counter))
                .await
                .unwrap();
        }
        made += 1;
    }
    Dataset {
        seed: vault,
        wide,
        deepest,
        nodes: made,
    }
}

fn percentiles(mut samples: Vec<Duration>) -> (Duration, Duration, Duration, Duration) {
    samples.sort_unstable();
    let at = |q: f64| samples[((samples.len() as f64 - 1.0) * q).round() as usize];
    (samples[0], at(0.50), at(0.95), at(0.99))
}

fn ms(duration: Duration) -> String {
    format!("{:.2}", duration.as_secs_f64() * 1000.0)
}

async fn measure<F, Fut>(label: &str, runs: usize, mut work: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = usize>,
{
    let cold = Instant::now();
    let rows = work().await;
    let cold = cold.elapsed();
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        work().await;
        samples.push(start.elapsed());
    }
    let (min, p50, p95, p99) = percentiles(samples);
    println!(
        "| {label} | {rows} | {} | {} | {} | {} | {} |",
        ms(cold),
        ms(min),
        ms(p50),
        ms(p95),
        ms(p99)
    );
}

fn size(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

fn open(dir: &Path) -> Catalog {
    std::fs::create_dir_all(dir).unwrap();
    Catalog::open_with_guard(
        CatalogOptions::new(dir.join("catalog.sqlite3"), dir.join("backups")),
        WriterLock::acquire(dir).unwrap(),
    )
    .unwrap()
}

pub async fn run(nodes: u64, seed: u64, dir: &Path, runs: usize) {
    let catalog = open(&dir.join("source"));
    let handle = catalog.handle();
    let started = Instant::now();
    let data = generate(&handle, nodes, seed).await;
    let generated = started.elapsed();
    // Closed and opened again, as the app does between sessions: the
    // queries run on a catalog as it is reopened (#65, PRAGMA optimize).
    drop(handle);
    let closing = Instant::now();
    catalog.close().unwrap();
    let closed = closing.elapsed();
    let opening = Instant::now();
    let catalog = open(&dir.join("source"));
    let opened = opening.elapsed();
    let handle = catalog.handle();
    let db = dir.join("source/catalog.sqlite3");
    println!("## Catalogo: {} nodi (seed {seed})\n", data.nodes);
    println!(
        "Generazione {:.1} s. DB {} KiB, WAL {} KiB. Chiusura {} ms, riapertura {} ms.\n",
        generated.as_secs_f64(),
        size(&db) / 1024,
        size(&db.with_extension("sqlite3-wal")) / 1024,
        closed.as_millis(),
        opened.as_millis()
    );
    println!("| Misura | Righe | Fredda ms | Min ms | p50 ms | p95 ms | p99 ms |");
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    let vault = data.seed.vault_id;
    measure("elenco 200 righe, cartella ampia", runs, || async {
        handle
            .children(ChildrenQuery::new(vault, data.wide), None)
            .await
            .unwrap()
            .items
            .len()
    })
    .await;
    // Orders chosen by a click on a column header (schema 10): type has its
    // own index, size and upload date are sorted per page.
    for (label, sort, descending) in [
        ("per tipo", SortKey::Type, false),
        ("per dimensione", SortKey::Size, false),
        ("per dimensione, decrescente", SortKey::Size, true),
        ("per data di caricamento", SortKey::Uploaded, false),
    ] {
        let query = ChildrenQuery {
            sort,
            descending,
            ..ChildrenQuery::new(vault, data.wide)
        };
        measure(
            &format!("elenco 200 righe, cartella ampia, {label}"),
            runs,
            || {
                let query = query.clone();
                let handle = handle.clone();
                async move { handle.children(query, None).await.unwrap().items.len() }
            },
        )
        .await;
    }
    // A page deep in the folder, as reached by scrolling: page 251 by size.
    let by_size = ChildrenQuery {
        sort: SortKey::Size,
        ..ChildrenQuery::new(vault, data.wide)
    };
    let mut cursor = None;
    for _ in 0..250 {
        cursor = handle.children(by_size.clone(), cursor).await.unwrap().next;
        if cursor.is_none() {
            break;
        }
    }
    if let Some(deep) = cursor {
        measure(
            "elenco 200 righe, cartella ampia, per dimensione, pagina 251",
            runs,
            || {
                let (query, deep, handle) = (by_size.clone(), deep.clone(), handle.clone());
                async move {
                    handle
                        .children(query, Some(deep))
                        .await
                        .unwrap()
                        .items
                        .len()
                }
            },
        )
        .await;
    }
    measure("elenco 200 righe, radice", runs, || async {
        handle
            .children(ChildrenQuery::new(vault, data.seed.root_id), None)
            .await
            .unwrap()
            .items
            .len()
    })
    .await;
    measure("ricerca per prefisso \"caf\"", runs, || async {
        handle
            .search(SearchQuery::new(vault, "caf").unwrap(), None)
            .await
            .unwrap()
            .items
            .len()
    })
    .await;
    measure("breadcrumb a profondità massima", runs, || async {
        handle
            .breadcrumb(vault, data.deepest)
            .await
            .unwrap()
            .nodes
            .len()
    })
    .await;
    // Checkpoint snapshot and restore cost (#21 policy input).
    let records = dir.join("records.jsonl");
    let start = Instant::now();
    let snapshot = handle
        .checkpoint_records(vault, records.clone())
        .await
        .unwrap();
    let snapshot_time = start.elapsed();
    let target = open(&dir.join("restored"));
    let start = Instant::now();
    target
        .handle()
        .restore_checkpoint(
            data.seed.clone(),
            snapshot.seq,
            snapshot.head_hash,
            records.clone(),
        )
        .await
        .unwrap();
    let restore_time = start.elapsed();
    println!(
        "\nCheckpoint: record {} KiB ({} nodi), snapshot {} ms, restore {} ms.",
        size(&records) / 1024,
        snapshot.counts.nodes.get(),
        ms(snapshot_time),
        ms(restore_time)
    );
    target.close().unwrap();
    catalog.close().unwrap();
    if let Some(kib) = stage::peak_rss_kib() {
        println!("RSS di picco del processo: {:.1} MiB.", kib as f64 / 1024.0);
    }
}

/// Replays `events` signed directory events through the reducer and measures
/// a checkpoint snapshot every `cadence` events (#21 cadence input).
pub async fn run_replay(events: u64, cadence: u64, dir: &Path) -> Vec<(u64, u64)> {
    use gramvault_catalog::apply::ConfirmedEvent;
    use gramvault_protocol::{
        scalars::{ChatId, MessageId, RemoteLocator, WireInt, WireName},
        wire::{DirCreate, Event, Mutation},
    };
    let catalog = open(&dir.join("replay"));
    let handle = catalog.handle();
    let mut rng = Rng(27);
    let vault = VaultSeed {
        vault_id: VaultId::from_bytes(rng.id()).unwrap(),
        account_id: 1,
        chat_id: -100_000_000_002,
        root_id: NodeId::from_bytes(rng.id()).unwrap(),
        writer_id: WriterId::from_bytes(rng.id()).unwrap(),
        genesis_hash: Hash256::from_bytes([9; 32]),
        policy: VaultPolicy::default(),
        recipient_sha256: None,
    };
    handle.create_local_vault(vault.clone()).await.unwrap();
    let chat = ChatId::new(vault.chat_id).unwrap();
    let created_at = Timestamp::parse("2026-11-27T00:00:00Z").unwrap();
    let mut previous: gramvault_protocol::Hash256 = vault.genesis_hash.into();
    let mut apply = Vec::with_capacity(events as usize);
    let mut sizes = Vec::new();
    let mut snapshot_times = Vec::new();
    let started = Instant::now();
    for seq in 1..=events {
        let event = Event {
            vault_id: vault.vault_id.into(),
            writer_id: vault.writer_id.into(),
            seq: WireInt::new(seq).unwrap(),
            event_id: gramvault_domain::EventId::from_bytes(rng.id())
                .unwrap()
                .into(),
            operation_id: gramvault_domain::OperationId::from_bytes(rng.id())
                .unwrap()
                .into(),
            prev_event_hash: previous,
            created_at: created_at.clone(),
            mutation: Mutation::DirCreate(DirCreate {
                node_id: NodeId::from_bytes(rng.id()).unwrap().into(),
                parent_id: vault.root_id.into(),
                name: WireName::parse(&format!("evento {seq:07}")).unwrap(),
            }),
        }
        .encode()
        .unwrap();
        previous = event.event_hash;
        let start = Instant::now();
        handle
            .apply_confirmed(
                vault.vault_id,
                ConfirmedEvent {
                    remote: RemoteLocator {
                        chat_id: chat,
                        message_id: MessageId::new(seq as i64).unwrap(),
                    },
                    bytes: event.bytes,
                },
            )
            .await
            .unwrap();
        apply.push(start.elapsed());
        if seq % cadence == 0 {
            let out = dir.join(format!("snapshot-{seq}.jsonl"));
            let start = Instant::now();
            handle
                .checkpoint_records(vault.vault_id, out.clone())
                .await
                .unwrap();
            snapshot_times.push(start.elapsed());
            sizes.push((seq, size(&out)));
            let _ = std::fs::remove_file(out);
        }
    }
    let total = started.elapsed();
    let (min, p50, p95, p99) = percentiles(apply);
    println!("## Replay: {events} eventi firmati applicati dal reducer\n");
    println!(
        "Totale {:.1} s (snapshot inclusi). Per evento: min {} ms, p50 {} ms, p95 {} ms, p99 {} ms.\n",
        total.as_secs_f64(),
        ms(min),
        ms(p50),
        ms(p95),
        ms(p99)
    );
    println!("| Dopo eventi | Snapshot KiB | Tempo snapshot ms |");
    println!("| --- | --- | --- |");
    for ((seq, bytes), time) in sizes.iter().zip(&snapshot_times) {
        println!("| {seq} | {} | {} |", bytes / 1024, ms(*time));
    }
    println!("\n| Cadenza (eventi) | Checkpoint | Byte cumulativi KiB | Replay residuo max |");
    println!("| --- | --- | --- | --- |");
    for factor in [1_u64, 4, 10] {
        let every = cadence * factor;
        let chosen: Vec<_> = sizes.iter().filter(|(seq, _)| seq % every == 0).collect();
        let cumulative: u64 = chosen.iter().map(|(_, bytes)| bytes).sum();
        println!(
            "| {every} | {} | {} | {} |",
            chosen.len(),
            cumulative / 1024,
            every - 1
        );
    }
    catalog.close().unwrap();
    if let Some(kib) = stage::peak_rss_kib() {
        println!(
            "
RSS di picco del processo: {:.1} MiB.",
            kib as f64 / 1024.0
        );
    }
    sizes
}

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    if std::env::args().nth(1).as_deref() == Some("stage") {
        args.next();
        let mib: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(1024);
        let temp = tempfile::tempdir().unwrap();
        let dir = args
            .next()
            .map(PathBuf::from)
            .unwrap_or_else(|| temp.path().to_owned());
        if !dir.is_absolute() {
            eprintln!("the directory must be absolute");
            std::process::exit(2);
        }
        let report = stage::run_stage(mib.max(1), &dir);
        println!(
            "- Totale: {} MiB preparati in {:.2} s e riverificati in {:.2} s.",
            report.bytes >> 20,
            report.prepare.as_secs_f64(),
            report.verify.as_secs_f64()
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("contains") {
        args.next();
        let nodes: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(100_000);
        let seed: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(26);
        let temp = tempfile::tempdir().unwrap();
        contains::run(nodes, seed, temp.path(), 50).await;
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("replay") {
        args.next();
        let events: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(10_000);
        let cadence: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(500);
        let temp = tempfile::tempdir().unwrap();
        run_replay(events, cadence.max(1), temp.path()).await;
        return;
    }
    let nodes: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let seed: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(26);
    let keep = args.next().map(PathBuf::from);
    let temp = tempfile::tempdir().unwrap();
    let dir = keep.unwrap_or_else(|| temp.path().to_owned());
    if !dir.is_absolute() {
        eprintln!("the directory must be absolute");
        std::process::exit(2);
    }
    run(nodes, seed, &dir, 200).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_file_is_staged_and_verified_with_the_real_stager() {
        let dir = tempfile::tempdir().unwrap();
        let report = stage::run_stage(4, dir.path());
        assert_eq!(report.bytes, 4 << 20);
        assert!(report.prepare > Duration::ZERO && report.verify > Duration::ZERO);
        // The staging folder holds exactly the published copy.
        let staged: Vec<_> = std::fs::read_dir(dir.path().join("staging"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(staged.len(), 1);
        assert!(staged[0].ends_with(".ready"));
        if cfg!(target_os = "linux") {
            assert!(stage::peak_rss_kib().is_some_and(|kib| kib > 0));
        }
    }

    #[tokio::test]
    async fn a_small_dataset_is_deterministic_and_measurable() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let a = open(first.path());
        let b = open(second.path());
        let x = generate(&a.handle(), 400, 9).await;
        let y = generate(&b.handle(), 400, 9).await;
        assert_eq!(x.nodes, 400);
        assert_eq!(
            (x.seed.vault_id, x.wide, x.deepest),
            (y.seed.vault_id, y.wide, y.deepest)
        );
        let page = a
            .handle()
            .children(ChildrenQuery::new(x.seed.vault_id, x.wide), None)
            .await
            .unwrap();
        assert_eq!(page.items.len(), 200, "first page of the wide folder");
        let path = a
            .handle()
            .breadcrumb(x.seed.vault_id, x.deepest)
            .await
            .unwrap();
        assert_eq!(
            path.nodes.len(),
            101,
            "root plus a 100-level chain at 400 nodes"
        );
    }

    #[tokio::test]
    async fn replay_applies_a_signed_chain_and_snapshots_grow() {
        let dir = tempfile::tempdir().unwrap();
        let sizes = run_replay(60, 20, dir.path()).await;
        assert_eq!(
            sizes.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![20, 40, 60]
        );
        assert!(sizes.windows(2).all(|w| w[1].1 > w[0].1), "{sizes:?}");
    }
}
