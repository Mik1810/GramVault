//! Large-file staging (#27): copy + SHA-256 + fsync through the real
//! `Stager`, then a hash-only re-verification, with the process peak RSS
//! before and after. Local disk only: no network, no Telegram.
use gramvault_app::transfers::Stager;
use gramvault_domain::OperationId;
use std::{
    io::Write,
    path::Path,
    time::{Duration, Instant},
};

const MIB: u64 = 1 << 20;

/// Peak resident set size of this process in KiB (Linux `VmHWM`); `None`
/// where `/proc` is not available.
pub fn peak_rss_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
}

fn rss(label: &str) -> String {
    peak_rss_kib().map_or_else(
        || format!("{label}: n/d"),
        |kib| format!("{label}: {:.1} MiB", kib as f64 / 1024.0),
    )
}

fn rate(bytes: u64, time: Duration) -> f64 {
    bytes as f64 / MIB as f64 / time.as_secs_f64().max(1e-9)
}

/// Writes `mib` MiB of deterministic, incompressible bytes in 1 MiB chunks.
fn generate(path: &Path, mib: u64) {
    let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut state = 0x2026_1128_u64;
    let mut chunk = vec![0_u8; MIB as usize];
    for _ in 0..mib {
        for word in chunk.as_chunks_mut::<8>().0 {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *word = (z ^ (z >> 31)).to_le_bytes();
        }
        file.write_all(&chunk).unwrap();
    }
    file.into_inner().unwrap().sync_all().unwrap();
}

pub struct StageReport {
    pub bytes: u64,
    pub prepare: Duration,
    pub verify: Duration,
}

pub fn run_stage(mib: u64, dir: &Path) -> StageReport {
    let source = dir.join("source.bin");
    let staging = dir.join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    println!("## Staging di un file da {mib} MiB\n");
    println!("- {}", rss("RSS di picco all'avvio"));
    let start = Instant::now();
    generate(&source, mib);
    println!(
        "- Generazione della sorgente: {:.1} s; {}",
        start.elapsed().as_secs_f64(),
        rss("RSS di picco dopo la generazione")
    );
    let bytes = mib * MIB;
    let stager = Stager::new(staging.clone(), bytes * 2, 0, bytes * 2).unwrap();
    let operation = OperationId::new_random();
    let start = Instant::now();
    let staged = stager.prepare(operation, &source).unwrap();
    let prepare = start.elapsed();
    assert_eq!(staged.size, bytes);
    println!(
        "- Preparazione (copia, SHA-256, fsync): {:.2} s, {:.0} MiB/s; {}",
        prepare.as_secs_f64(),
        rate(bytes, prepare),
        rss("RSS di picco")
    );
    let start = Instant::now();
    stager.verify(operation, &staged).unwrap();
    let verify = start.elapsed();
    println!(
        "- Riverifica (solo lettura e SHA-256): {:.2} s, {:.0} MiB/s; {}",
        verify.as_secs_f64(),
        rate(bytes, verify),
        rss("RSS di picco")
    );
    println!(
        "- Spazio occupato durante la preparazione: sorgente {mib} MiB più copia in staging {mib} MiB."
    );
    StageReport {
        bytes,
        prepare,
        verify,
    }
}
