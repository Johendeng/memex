//! [BENCH-cpu01] CPU-usage feedback loop for vector embedding.
//!
//! Drives the exact production code path (BgeEmbedder::new + embed_batch, the
//! same calls embed_all_with_idx makes) on a fixed corpus and exits. The
//! wrapper script samples process CPU% — red = sustained near-100% of many
//! cores during the run; green = bounded CPU after the fix.
//!
//! This is a throwaway diagnostic harness — delete before merge (tagged
//! [BENCH-cpu01] for easy grep).

use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let n = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(2000);
    let batches = std::env::args()
        .nth(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(10);

    // Fixed pseudo-random corpus of Chinese+English sentences (deterministic).
    let mut seed = 0x5eed1234u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };
    let words = [
        "知识库", "搜索引擎", "向量", "嵌入", "索引", "检索", "语义", "批处理",
        "kernel", "memory", "vector", "embedding", "search", "index", "batch",
    ];
    let corpus: Vec<String> = (0..n)
        .map(|i| {
            let mut s = format!("句子{i:05} ");
            for _ in 0..8 {
                let w = words[(next() as usize) % words.len()];
                s.push_str(w);
                s.push(' ');
            }
            s
        })
        .collect();

    let t0 = Instant::now();
    eprintln!("[BENCH-cpu01] initializing embedder (this loads ONNX runtime)…");
    let embedder = memex::embed::BgeEmbedder::new()?;
    eprintln!("[BENCH-cpu01] model loaded in {:?}", t0.elapsed());

    let t1 = Instant::now();
    let mut acc = 0usize;
    for _ in 0..batches {
        let embs = embedder.embed_batch(&corpus)?;
        acc += embs.len();
    }
    let d = t1.elapsed();
    eprintln!(
        "[BENCH-cpu01] embedded {acc} chunks in {d:?} ({:.0} chunks/s, avg {:.1} ms/chunk)",
        acc as f64 / d.as_secs_f64(),
        d.as_secs_f64() * 1000.0 / acc as f64
    );

    // Equivalence capture: embed the first 64 corpus texts as one batch and
    // dump raw f32 vectors, so the pre-fix (fastembed) and post-fix (direct
    // ort) implementations can be compared bit-for-bit (well, with tolerance).
    let probe: Vec<String> = corpus.iter().take(64).cloned().collect();
    let embs = embedder.embed_batch(&probe)?;
    let dump = std::env::var("MEMEX_BENCH_DUMP").unwrap_or_default();
    if !dump.is_empty() {
        let mut buf: Vec<u8> = Vec::with_capacity(embs.len() * embs[0].len() * 4);
        for e in &embs {
            for v in e {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        std::fs::write(&dump, &buf)?;
        eprintln!("[BENCH-cpu01] dumped {}x{} vectors to {dump}", embs.len(), embs[0].len());
    }
    // Checksum line regardless, for a quick eyeball comparison.
    let mut sum = 0f64;
    let mut max = f64::NEG_INFINITY;
    for e in &embs {
        for v in e {
            sum += *v as f64;
            if (*v as f64) > max {
                max = *v as f64;
            }
        }
    }
    eprintln!("[BENCH-cpu01] probe checksum: sum={sum:.6} max={max:.6} dims={}", embs[0].len());
    Ok(())
}
