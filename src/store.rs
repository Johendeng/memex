//! Persistence: JSON metadata (`meta.json`) + bincode bigram index (`index.bin`)
//! + external chunk text store (`chunks.text`).
//!
//! Index root: `<MEMEX_HOME>/data` (resolves to the exe's directory by default;
//! see `config.rs` for the full resolution chain).
//!
//! Plan B memory optimization: chunk text is stored in a separate file
//! (`chunks.text`), not in the bincode index. This reduces resident memory
//! from ~1.12GB to ~30MB. Text is read on-demand via byte offsets.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::filter::FilterRules;

pub fn index_dir() -> Result<PathBuf> {
    let dir = crate::config::data_dir();
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn meta_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("meta.json"))
}

fn index_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("index.bin"))
}

/// Rotate `<name>.bak` before overwriting a persisted file, so a later
/// truncated/corrupted write can self-heal from the previous generation.
/// At most once per file per process: these files can be hundreds of MB and
/// watcher saves fire often — the process-start copy is the "last known
/// good" generation, later in-process saves add nothing but disk wear.
/// Best-effort: failures (first run, missing file) are silently ignored.
pub fn rotate_backup(p: &std::path::Path) {
    use std::sync::Mutex;
    static ROTATED: Mutex<Option<std::collections::HashSet<PathBuf>>> = Mutex::new(None);
    let mut guard = match ROTATED.lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let set = guard.get_or_insert_with(std::collections::HashSet::new);
    if !set.insert(p.to_path_buf()) {
        return; // already rotated this file in this process
    }
    if !p.exists() {
        return;
    }
    let bak = p.with_extension(format!(
        "{}.bak",
        p.extension().and_then(|e| e.to_str()).unwrap_or("")
    ));
    let _ = std::fs::copy(p, &bak);
}

/// Path to the external chunk text file.
fn chunks_text_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("chunks.text"))
}

/// Append texts to chunks.text on disk and return per-chunk start byte offsets.
/// This is the disk I/O phase that should be done WITHOUT holding the idx write lock.
/// Returns None on I/O error.
pub fn append_texts_to_disk(texts: &[String]) -> Option<Vec<u64>> {
    let path = chunks_text_path().ok()?;
    let current_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

    let mut offsets = Vec::with_capacity(texts.len());
    let mut offset = current_size;
    for text in texts {
        offsets.push(offset);
        offset += text.len() as u64;
    }

    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;

    for text in texts {
        file.write_all(text.as_bytes()).ok()?;
    }
    file.flush().ok()?;

    Some(offsets)
}

/// Path to the external postings data file (raw posting bytes).
fn postings_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("postings.bin"))
}

/// Path to the postings index file (bincode: Vec<(String, u64, u32)>).
fn postings_idx_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("postings.idx"))
}

/// Path to the postings delta file (bincode: HashMap<String, Vec<Posting>>).
/// Stores incremental postings added during serve mode (watcher updates).
fn postings_delta_path() -> Result<PathBuf> {
    Ok(index_dir()?.join("postings.delta"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderRec {
    pub id: i64,
    pub path: String,
    pub added_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRec {
    pub id: i64,
    pub folder_id: i64,
    pub rel_path: String,
    pub ext: String,
    pub size: u64,
    pub mtime: u64,
    #[serde(default)]
    pub content_indexed: bool,
    /// 信息密度评分 0-100（density.rs 三层漏斗）。0 = 未评分（旧数据，迁移时补）。
    /// <25 不进任何索引；25-64 只进 bigram；≥65 进向量层。
    #[serde(default)]
    pub value_score: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagRec {
    pub file_id: i64,
    pub dim: String,
    pub value: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfidenceRec {
    pub file_id: i64,
    pub score: f64,
    pub at: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

pub const CONFIDENCE_THRESHOLD: f64 = 0.85;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    #[serde(default)]
    pub folders: Vec<FolderRec>,
    #[serde(default)]
    pub files: Vec<FileRec>,
    #[serde(default = "default_one")]
    pub next_folder_id: i64,
    #[serde(default = "default_one")]
    pub next_file_id: i64,
    #[serde(default = "FilterRules::default")]
    pub filter_rules: FilterRules,
    #[serde(default)]
    pub tags: Vec<TagRec>,
    #[serde(default)]
    pub confidence: Vec<ConfidenceRec>,
    #[serde(default)]
    pub dup_counts: HashMap<i64, u32>,
}

fn default_one() -> i64 {
    1
}

impl Meta {
    pub fn load() -> Result<Self> {
        let p = meta_path()?;
        if p.exists() {
            let parsed: anyhow::Result<Self> = std::fs::read_to_string(&p)
                .map_err(Into::into)
                .and_then(|s| serde_json::from_str(&s).map_err(Into::into));
            match parsed {
                Ok(m) => Ok(m),
                Err(e) => {
                    // Self-heal: fall back to the previous generation.
                    let bak = p.with_extension("json.bak");
                    if bak.exists() {
                        eprintln!("meta.json corrupted ({e:#}); restoring from meta.json.bak");
                        let s = std::fs::read_to_string(&bak)?;
                        Ok(serde_json::from_str(&s)?)
                    } else {
                        Err(e.context("meta.json corrupted and no backup available"))
                    }
                }
            }
        } else {
            Ok(Meta {
                folders: Vec::new(),
                files: Vec::new(),
                next_folder_id: 1,
                next_file_id: 1,
                filter_rules: FilterRules::default(),
                tags: Vec::new(),
                confidence: Vec::new(),
                dup_counts: HashMap::new(),
            })
        }
    }

    pub fn save(&self) -> Result<()> {
        let p = meta_path()?;
        let s = serde_json::to_string_pretty(self)?;
        // Rotate a backup so a corrupted meta.json can self-heal on load.
        rotate_backup(&p);
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, s)?;
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }
}

// ---------- folder ops ----------

pub fn add_folder(meta: &mut Meta, path: &str) -> Result<i64> {
    let abs = std::fs::canonicalize(path).with_context(|| format!("invalid path: {path}"))?;
    let raw = abs.to_string_lossy().to_string();
    let pstr = raw
        .strip_prefix(r"\\?\")
        .map(String::from)
        .unwrap_or(raw);
    if let Some(f) = meta.folders.iter().find(|f| f.path == pstr) {
        return Ok(f.id);
    }
    let id = meta.next_folder_id;
    meta.next_folder_id += 1;
    meta.folders.push(FolderRec {
        id,
        path: pstr,
        added_at: now(),
    });
    Ok(id)
}

pub fn remove_folder(meta: &mut Meta, id: i64) {
    meta.folders.retain(|f| f.id != id);
    meta.files.retain(|f| f.folder_id != id);
    meta.tags.retain(|t| {
        meta.files.iter().any(|f| f.id == t.file_id) || false
    });
    meta.confidence.retain(|c| {
        meta.files.iter().any(|f| f.id == c.file_id)
    });
}

pub fn find_file<'a>(meta: &'a Meta, file: &str) -> Option<&'a FileRec> {
    if let Ok(id) = file.parse::<i64>() {
        return meta.files.iter().find(|f| f.id == id);
    }
    let needle = file.replace('\\', "/");
    meta.files
        .iter()
        .find(|f| f.rel_path.replace('\\', "/").to_lowercase().contains(&needle.to_lowercase()))
}

pub fn tags_of(meta: &Meta, file_id: i64) -> Vec<&TagRec> {
    meta.tags.iter().filter(|t| t.file_id == file_id).collect()
}

pub fn confidence_of(meta: &Meta, file_id: i64) -> Option<&ConfidenceRec> {
    meta.confidence.iter().find(|c| c.file_id == file_id)
}

fn now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().to_string())
        .unwrap_or_default()
}

// ---------- bigram inverted index (Plan B: text separated) ----------

/// Chunk metadata without the text itself. Text lives in `chunks.text`.
/// `char_len` is precomputed for BM25 length normalization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkRec {
    pub file_id: i64,
    pub seq: i64,
    #[serde(default)]
    pub char_len: u32,
    /// 信息密度漏斗：该 chunk 所属文件的 value_score ≥ VECTOR_PASS。
    /// false = 不进向量层（embed 写空向量标记，语义搜索跳过）。
    #[serde(default)]
    pub vector_ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Posting {
    pub chunk_id: u32,
    pub count: u32,
}

/// Plan B+: BigramIndex holds metadata + text offsets in memory.
/// Postings are stored on disk (`postings.bin`) and accessed via mmap.
/// During indexing, postings are held in a HashMap (write mode).
/// During serving, postings are mmap'd (read mode, ~50MB resident).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct BigramIndex {
    pub chunks: Vec<ChunkRec>,
    /// In-memory postings (indexing mode only). Empty in serve mode.
    #[serde(skip)]
    pub postings: HashMap<String, Vec<Posting>>,
    /// Byte offsets into `chunks.text`. Length = chunks.len() + 1.
    /// chunk i's text bytes = text_offsets[i] .. text_offsets[i+1].
    /// Dead chunks: text_offsets[i] == text_offsets[i+1] (zero-length).
    #[serde(default)]
    pub text_offsets: Vec<u64>,
    #[serde(skip)]
    pub file_chunks: HashMap<i64, Vec<u32>>,
    /// Serve mode: bigram → (offset, count) in postings.bin.
    #[serde(skip)]
    pub postings_index: HashMap<String, (u64, u32)>,
    /// Serve mode: mmap of postings.bin.
    #[serde(skip)]
    pub postings_mmap: Option<memmap2::Mmap>,
    /// Delta postings for incremental updates in mmap mode (watcher).
    /// Small HashMap — only new postings since last full reindex.
    #[serde(skip)]
    pub postings_delta: HashMap<String, Vec<Posting>>,
}

const DEAD_CHUNK: i64 = 0;

impl BigramIndex {
    /// Magic version byte: v3 = Plan B+ (postings externalized via mmap).
    /// v2 = Plan B (postings in bincode). v1 = legacy (text in ChunkRec).
    const VERSION_V3: u8 = 0xFC;
    /// v4 = v3 + ChunkRec.vector_ok（信息密度漏斗）。
    /// bincode 非自描述，结构体加字段无法读旧数据，必须靠版本号区分。
    const VERSION_V4: u8 = 0xFE;

    /// postings.delta 定量合并阈值（posting 条数，≈16MB 序列化数据）。
    /// 把 delta 的稳态内存/文件体积钉在这个量级；超了就合并回 postings.bin。
    const DELTA_MERGE_THRESHOLD: usize = 2_000_000;

    pub fn load() -> Result<Self> {
        let p = index_path()?;
        if !p.exists() {
            return Ok(BigramIndex::default());
        }
        let bytes = match std::fs::read(&p) {
            Ok(b) => b,
            Err(e) => return Self::load_bak_fallback(&p, e.into()),
        };
        if bytes.is_empty() {
            return Self::load_bak_fallback(&p, anyhow::anyhow!("index.bin is empty (truncated write)"));
        }

        if bytes[0] == Self::VERSION_V4 {
            // v4 = Plan B+ + ChunkRec.vector_ok.
            let mut idx: BigramIndex = bincode::deserialize(&bytes[1..])
                .context("index.bin v4 deserialization failed")?;
            idx.rebuild_file_chunks_map();
            // Fix text_offsets if needed
            if idx.text_offsets.len() != idx.chunks.len() + 1 {
                let ct_path = chunks_text_path()?;
                let file_size = std::fs::metadata(&ct_path).map(|m| m.len()).unwrap_or(0);
                idx.text_offsets.clear();
                idx.text_offsets.resize(idx.chunks.len() + 1, 0);
                idx.text_offsets[idx.chunks.len()] = file_size;
            }
            // Load postings index + mmap
            idx.load_postings_disk()?;
            // Load delta (incremental postings from watcher updates)
            idx.load_delta();
            // delta 超阈值就立即合并回 postings.bin —— 否则每次启动都要把
            // GB 级 delta 全量反序列化驻留内存。合并是一次性的：合并完
            // postings.delta 文件消失，之后启动只 mmap postings.bin。
            if let Err(e) = idx.maybe_merge_delta() {
                eprintln!("startup delta merge failed (non-fatal): {e:#}");
            }
            Ok(idx)
        } else if bytes[0] == Self::VERSION_V3 {
            // v3 (Plan B+, pre-funnel): ChunkRec 没有 vector_ok 字段。
            // bincode 非自描述 → 用旧结构反序列化再转换。旧数据无密度
            // 信息，先假定 vector_ok=true，Phase-1 重扫重打分后纠正。
            #[derive(Deserialize)]
            struct V3Chunk {
                file_id: i64,
                seq: i64,
                #[serde(default)]
                char_len: u32,
            }
            #[derive(Deserialize)]
            struct V3Index {
                chunks: Vec<V3Chunk>,
                #[serde(default)]
                text_offsets: Vec<u64>,
            }
            let v3: V3Index = bincode::deserialize(&bytes[1..])
                .context("index.bin v3 deserialization failed")?;
            let mut idx = BigramIndex {
                chunks: v3
                    .chunks
                    .into_iter()
                    .map(|c| ChunkRec {
                        file_id: c.file_id,
                        seq: c.seq,
                        char_len: c.char_len,
                        vector_ok: true,
                    })
                    .collect(),
                postings: HashMap::new(),
                text_offsets: v3.text_offsets,
                file_chunks: HashMap::new(),
                postings_index: HashMap::new(),
                postings_mmap: None,
                postings_delta: HashMap::new(),
            };
            idx.rebuild_file_chunks_map();
            if idx.text_offsets.len() != idx.chunks.len() + 1 {
                let ct_path = chunks_text_path()?;
                let file_size = std::fs::metadata(&ct_path).map(|m| m.len()).unwrap_or(0);
                idx.text_offsets.clear();
                idx.text_offsets.resize(idx.chunks.len() + 1, 0);
                idx.text_offsets[idx.chunks.len()] = file_size;
            }
            eprintln!(
                "index.bin v3 → v4: {} chunks (vector_ok=true 待重扫纠正)",
                idx.chunks.len()
            );
            idx.save()?; // 升级存盘为 v4（postings 已外置，save 不动 postings.bin）
            idx.load_postings_disk()?;
            idx.load_delta();
            Ok(idx)
        } else if bytes[0] == 0xFD {
            // Plan B format (v2): postings serialized in bincode.
            // Since postings is now #[serde(skip)], use a separate struct.
            #[derive(Deserialize)]
            struct V2Index {
                chunks: Vec<ChunkRec>,
                postings: HashMap<String, Vec<Posting>>,
                #[serde(default)]
                text_offsets: Vec<u64>,
                #[serde(default)]
                file_chunks: HashMap<i64, Vec<u32>>,
            }
            let v2: V2Index = bincode::deserialize(&bytes[1..])
                .context("index.bin v2 deserialization failed")?;
            let mut idx = BigramIndex {
                chunks: v2.chunks,
                postings: v2.postings,
                text_offsets: v2.text_offsets,
                file_chunks: v2.file_chunks,
                postings_index: HashMap::new(),
                postings_mmap: None,
                postings_delta: HashMap::new(),
            };
            idx.rebuild_file_chunks_map();
            if idx.text_offsets.len() != idx.chunks.len() + 1 {
                let ct_path = chunks_text_path()?;
                let file_size = std::fs::metadata(&ct_path).map(|m| m.len()).unwrap_or(0);
                idx.text_offsets.clear();
                idx.text_offsets.resize(idx.chunks.len() + 1, 0);
                idx.text_offsets[idx.chunks.len()] = file_size;
            }
            // Save in v3 format (writes postings to disk)
            idx.save()?;
            // Now load postings from disk (mmap mode)
            idx.postings.clear();
            idx.load_postings_disk()?;
            Ok(idx)
        } else {
            // Legacy format (v1: ChunkRec had text: String, no version prefix)
            migrate_old_format(&bytes)
        }
    }

    /// Try to load from the `.bak` sibling (rotate_backup writes it).
    /// Called when the primary file is unreadable/empty.
    fn load_bak_fallback(p: &std::path::Path, cause: anyhow::Error) -> Result<Self> {
        let bak = p.with_extension("bin.bak");
        if bak.exists() {
            let bak_bytes = std::fs::read(&bak)?;
            if !bak_bytes.is_empty()
                && (bak_bytes[0] == Self::VERSION_V4 || bak_bytes[0] == Self::VERSION_V3)
            {
                eprintln!(
                    "index.bin unusable ({cause:#}); loading index.bin.bak ({} bytes)",
                    bak_bytes.len()
                );
                let mut idx: BigramIndex = bincode::deserialize(&bak_bytes[1..])
                    .context("index.bin.bak deserialization failed")?;
                idx.rebuild_file_chunks_map();
                if idx.text_offsets.len() != idx.chunks.len() + 1 {
                    let ct_path = chunks_text_path()?;
                    let file_size = std::fs::metadata(&ct_path).map(|m| m.len()).unwrap_or(0);
                    idx.text_offsets.clear();
                    idx.text_offsets.resize(idx.chunks.len() + 1, 0);
                    idx.text_offsets[idx.chunks.len()] = file_size;
                }
                idx.load_postings_disk()?;
                idx.load_delta();
                if let Err(e) = idx.maybe_merge_delta() {
                    eprintln!("startup delta merge failed (non-fatal): {e:#}");
                }
                return Ok(idx);
            }
        }
        // No usable backup: bubble the original error up.
        Err(cause.context("index.bin unusable and no valid backup"))
    }

    pub fn save(&self) -> Result<()> {
        let p = index_path()?;
        // Rotate a backup so a corrupted index.bin can self-heal on load.
        rotate_backup(&p);
        // Serialize only chunks + text_offsets (postings are #[serde(skip)])
        let mut bytes = vec![Self::VERSION_V4];
        bytes.extend_from_slice(&bincode::serialize(self)?);
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &p)?;

        // Postings are NOT written here — use save_postings() for that.
        // This makes interim saves during indexing fast (O(chunks) not O(postings)).
        // Save delta if non-empty (incremental watcher updates in mmap mode).
        self.save_delta();
        Ok(())
    }

    /// Save everything including postings to disk. Call at end of indexing.
    pub fn save_postings(&self) -> Result<()> {
        self.save()?;
        if !self.postings.is_empty() {
            self.save_postings_disk()?;
        }
        Ok(())
    }

    /// After incremental updates in serve mode, save postings and switch
    /// back to mmap mode to free ~950MB of HashMap memory.
    /// Call this after watcher/incremental updates instead of save_postings().
    pub fn save_postings_and_switch_to_mmap(&mut self) -> Result<()> {
        self.save()?;
        if !self.postings.is_empty() {
            self.save_postings_disk()?;
            // Clear HashMap to free memory, then reload mmap
            self.postings.clear();
            self.postings.shrink_to_fit();
            self.load_postings_disk()?;
            eprintln!("postings switched back to mmap mode");
        }
        Ok(())
    }

    /// delta 中的 posting 总数（合并阈值判据；O(bigram 数)，毫秒级）。
    fn delta_posting_count(&self) -> usize {
        self.postings_delta.values().map(|v| v.len()).sum()
    }

    /// delta 增长超过阈值时合并回 postings.bin。
    ///
    /// 背景：mmap（serve）模式下 add_file/remove_file 只写 postings_delta，
    /// 而合并原本只发生在索引模式切换时 —— 长期运行的进程里 delta 只增不减，
    /// 下次启动 load_delta() 又把它全量反序列化驻留内存（线上曾到
    /// 2.6GB / 3.4 亿 posting）。此方法在写路径上按阈值定量合并。
    pub fn maybe_merge_delta(&mut self) -> Result<bool> {
        if self.delta_posting_count() < Self::DELTA_MERGE_THRESHOLD {
            return Ok(false);
        }
        if self.postings.is_empty() && self.postings_mmap.is_none() {
            // 无基础 postings.bin（全新索引）：delta 即全部数据，不合并。
            return Ok(false);
        }
        eprintln!(
            "delta merge: {} postings >= threshold {}, merging into postings.bin",
            self.delta_posting_count(),
            Self::DELTA_MERGE_THRESHOLD
        );
        let now = std::time::Instant::now();
        if self.postings.is_empty() {
            // mmap 模式：流式合并，不把基础 postings 拉回内存
            self.merge_delta_streaming()?;
        } else {
            // 索引模式：HashMap 是权威数据，折叠 delta 后落盘再切回 mmap
            self.ensure_indexing_mode();
            self.save_postings_disk()?;
            self.postings.clear();
            self.postings.shrink_to_fit();
            self.load_postings_disk()?;
        }
        eprintln!("delta merge done in {:.1}s", now.elapsed().as_secs_f32());
        Ok(true)
    }

    /// 流式合并：base 直接从旧 mmap 拷到新 postings.bin，delta 追加在后面。
    /// 结果与 get_postings() 的读取语义完全一致（base + delta）。
    /// 不把基础 postings 物化成 HashMap，峰值内存 = 已有的 delta。
    fn merge_delta_streaming(&mut self) -> Result<()> {
        use std::io::{Seek, Write};
        let pb_path = postings_path()?;
        let idx_path = postings_idx_path()?;
        let base_index = std::mem::take(&mut self.postings_index);
        let mut old_mmap = self.postings_mmap.take();
        let delta = std::mem::take(&mut self.postings_delta);

        let merged: Result<()> = (|| {
            // base 与 delta 的 key 并集（排序保证确定性，与 save_postings_disk 一致）
            let mut keys: Vec<String> = base_index.keys().chain(delta.keys()).cloned().collect();
            keys.sort();
            keys.dedup();

            let new_pb = pb_path.with_extension("bin.new");
            let mut out = std::fs::File::create(&new_pb)?;
            let mut new_index: Vec<(String, u64, u32)> = Vec::with_capacity(keys.len());
            let mut buf: Vec<u8> = Vec::with_capacity(1 << 20);
            for bg in &keys {
                let offset = out.stream_position()?;
                let mut count: u64 = 0;
                if let (Some(m), Some(&(off, cnt))) = (old_mmap.as_ref(), base_index.get(bg)) {
                    let start = off as usize;
                    let end = start + cnt as usize * 8;
                    if end <= m.len() {
                        out.write_all(&m[start..end])?;
                        count += cnt as u64;
                    }
                }
                if let Some(posts) = delta.get(bg) {
                    buf.clear();
                    for p in posts {
                        buf.extend_from_slice(&p.chunk_id.to_le_bytes());
                        buf.extend_from_slice(&p.count.to_le_bytes());
                    }
                    out.write_all(&buf)?;
                    count += posts.len() as u64;
                }
                if count > 0 {
                    new_index.push((bg.clone(), offset, count as u32));
                }
            }
            out.flush()?;
            drop(out);
            let new_idx = idx_path.with_extension("idx.new");
            std::fs::write(&new_idx, &bincode::serialize(&new_index)?)?;
            // Windows：rename 前必须先解除旧文件的 mmap 句柄
            old_mmap = None;
            std::fs::rename(&new_pb, &pb_path)?;
            std::fs::rename(&new_idx, &idx_path)?;
            self.postings_index = new_index
                .into_iter()
                .map(|(b, o, c)| (b, (o, c)))
                .collect();
            let file = std::fs::File::open(&pb_path)?;
            self.postings_mmap = Some(unsafe { memmap2::Mmap::map(&file)? });
            Ok(())
        })();

        match merged {
            Ok(()) => {
                // delta 已折叠进 postings.bin：清掉 postings.delta 文件
                self.save_delta();
                eprintln!(
                    "postings.bin rewritten (delta merged): {} bigrams, {} bytes",
                    self.postings_index.len(),
                    std::fs::metadata(&pb_path).map(|m| m.len()).unwrap_or(0)
                );
                Ok(())
            }
            Err(e) => {
                // 尽力恢复内存态（rename 之前的失败不动磁盘文件）
                self.postings_index = base_index;
                self.postings_mmap = old_mmap;
                self.postings_delta = delta;
                Err(e)
            }
        }
    }

    /// Save delta postings to postings.delta file.
    fn save_delta(&self) {
        let path = match postings_delta_path() {
            Ok(p) => p,
            Err(_) => return,
        };
        if self.postings_delta.is_empty() {
            // Remove stale delta file if delta is empty
            let _ = std::fs::remove_file(&path);
            return;
        }
        match bincode::serialize(&self.postings_delta) {
            Ok(bytes) => {
                if let Err(e) = std::fs::write(&path, &bytes) {
                    eprintln!("save_delta: write failed: {e}");
                }
            }
            Err(e) => eprintln!("save_delta: serialize failed: {e}"),
        }
    }

    /// Load delta postings from postings.delta file.
    fn load_delta(&mut self) {
        let path = match postings_delta_path() {
            Ok(p) => p,
            Err(_) => return,
        };
        if !path.exists() {
            return;
        }
        match std::fs::read(&path) {
            Ok(bytes) => {
                match bincode::deserialize::<HashMap<String, Vec<Posting>>>(&bytes) {
                    Ok(delta) => {
                        self.postings_delta = delta;
                        if !self.postings_delta.is_empty() {
                            eprintln!(
                                "delta loaded: {} bigrams with new postings",
                                self.postings_delta.len()
                            );
                        }
                    }
                    Err(e) => eprintln!("load_delta: deserialize failed: {e}"),
                }
            }
            Err(e) => eprintln!("load_delta: read failed: {e}"),
        }
    }

    /// Write postings to postings.bin (raw data) + postings.idx (index).
    fn save_postings_disk(&self) -> Result<()> {
        let pb_path = postings_path()?;
        let idx_path = postings_idx_path()?;

        // Sort bigrams for deterministic order
        let mut entries: Vec<(&String, &Vec<Posting>)> =
            self.postings.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));

        use std::io::{Write, Seek};
        let mut file = std::fs::File::create(&pb_path)?;
        let mut index: Vec<(String, u64, u32)> = Vec::with_capacity(entries.len());

        for (bigram, postings) in &entries {
            let offset = file.stream_position()?;
            // Write raw posting data: each Posting is 8 bytes (u32 + u32 LE)
            for p in *postings {
                file.write_all(&p.chunk_id.to_le_bytes())?;
                file.write_all(&p.count.to_le_bytes())?;
            }
            index.push((bigram.to_string(), offset, postings.len() as u32));
        }
        file.flush()?;
        drop(file);

        // Write index as bincode
        let idx_bytes = bincode::serialize(&index)?;
        let tmp = idx_path.with_extension("tmp");
        std::fs::write(&tmp, &idx_bytes)?;
        std::fs::rename(&tmp, &idx_path)?;

        eprintln!(
            "postings saved: {} bigrams, {} bytes data",
            entries.len(),
            std::fs::metadata(&pb_path)?.len()
        );
        Ok(())
    }

    /// Load postings from disk into mmap + index (serve mode).
    pub fn load_postings_disk(&mut self) -> Result<()> {
        let pb_path = postings_path()?;
        let idx_path = postings_idx_path()?;

        if !pb_path.exists() || !idx_path.exists() {
            eprintln!("postings files not found, will use in-memory mode");
            return Ok(());
        }

        // Load index
        let idx_bytes = std::fs::read(&idx_path)?;
        let index: Vec<(String, u64, u32)> = bincode::deserialize(&idx_bytes)
            .context("postings.idx deserialization failed")?;

        self.postings_index = HashMap::with_capacity(index.len());
        for (bigram, offset, count) in index {
            self.postings_index.insert(bigram, (offset, count));
        }

        // mmap postings data
        let file = std::fs::File::open(&pb_path)?;
        let mmap = unsafe { memmap2::Mmap::map(&file)? };
        self.postings_mmap = Some(mmap);

        eprintln!(
            "postings loaded (mmap): {} bigrams",
            self.postings_index.len()
        );
        Ok(())
    }

    /// Get postings for a bigram. Works in both indexing (HashMap) and
    /// serve (mmap) modes.
    pub fn get_postings(&self, bigram: &str) -> Vec<Posting> {
        // Try HashMap first (indexing mode)
        if let Some(p) = self.postings.get(bigram) {
            return p.clone();
        }
        // Serve mode: read from mmap, then merge delta
        let mut result = Vec::new();
        if let Some(mmap) = &self.postings_mmap {
            if let Some(&(offset, count)) = self.postings_index.get(bigram) {
                let start = offset as usize;
                let end = start + (count as usize) * 8;
                if end <= mmap.len() {
                    result.reserve(count as usize);
                    for i in 0..count as usize {
                        let off = start + i * 8;
                        let chunk_id = u32::from_le_bytes([
                            mmap[off], mmap[off + 1], mmap[off + 2], mmap[off + 3],
                        ]);
                        let cnt = u32::from_le_bytes([
                            mmap[off + 4], mmap[off + 5], mmap[off + 6], mmap[off + 7],
                        ]);
                        result.push(Posting { chunk_id, count: cnt });
                    }
                }
            }
        }
        // Merge delta (new postings from incremental watcher updates)
        if let Some(delta) = self.postings_delta.get(bigram) {
            result.extend_from_slice(delta);
        }
        result
    }

    /// All indexed bigrams containing `c` (in either position), both modes.
    /// 单字查询用：一个 chunk 包含字符 c ⟺ 某个含 c 的 bigram 的 postings
    /// 覆盖该 chunk（除长度 1 的孤字 chunk 外）。让单字搜索走倒排索引，
    /// 而不是对 600 万 chunk 逐个读文件做 contains。
    pub fn bigrams_containing(&self, c: char) -> Vec<String> {
        let mut out = Vec::new();
        if !self.postings.is_empty() {
            // 索引模式：HashMap 是权威数据（delta 已在切换时折叠）
            for bg in self.postings.keys() {
                if bg.contains(c) {
                    out.push(bg.clone());
                }
            }
        } else {
            // mmap 模式：base + delta（delta 中可能与 base 重复，去重）
            for bg in self.postings_index.keys() {
                if bg.contains(c) {
                    out.push(bg.clone());
                }
            }
            for bg in self.postings_delta.keys() {
                if bg.contains(c) && !self.postings_index.contains_key(bg) {
                    out.push(bg.clone());
                }
            }
        }
        out
    }

    /// Number of unique bigrams (works in both modes).
    pub fn bigram_count(&self) -> usize {
        if !self.postings.is_empty() {
            self.postings.len()
        } else {
            // mmap mode: count unique bigrams in both index and delta
            let mut count = self.postings_index.len();
            for bg in self.postings_delta.keys() {
                if !self.postings_index.contains_key(bg) {
                    count += 1;
                }
            }
            count
        }
    }

    /// Switch from serve mode (mmap) to indexing mode (HashMap).
    /// Called before any write operation (add_file, remove_file, compact).
    /// Merges delta into main HashMap if any.
    fn ensure_indexing_mode(&mut self) {
        if self.postings_mmap.is_none() {
            // Already in indexing mode — just merge delta
            if !self.postings_delta.is_empty() {
                for (bg, delta_posts) in self.postings_delta.drain() {
                    self.postings.entry(bg).or_default().extend(delta_posts);
                }
                self.save_delta(); // Clear delta file
            }
            return;
        }
        let mmap = self.postings_mmap.take().unwrap();
        let index = std::mem::take(&mut self.postings_index);
        for (bigram, (offset, count)) in index {
            let start = offset as usize;
            let end = start + (count as usize) * 8;
            let mut postings = Vec::with_capacity(count as usize);
            if end <= mmap.len() {
                for i in 0..count as usize {
                    let off = start + i * 8;
                    let chunk_id = u32::from_le_bytes([
                        mmap[off], mmap[off + 1], mmap[off + 2], mmap[off + 3],
                    ]);
                    let cnt = u32::from_le_bytes([
                        mmap[off + 4], mmap[off + 5], mmap[off + 6], mmap[off + 7],
                    ]);
                    postings.push(Posting { chunk_id, count: cnt });
                }
            }
            self.postings.insert(bigram, postings);
        }
        self.postings_mmap = None;
        // Merge delta into main HashMap
        if !self.postings_delta.is_empty() {
            for (bg, delta_posts) in self.postings_delta.drain() {
                self.postings.entry(bg).or_default().extend(delta_posts);
            }
            self.save_delta(); // Clear delta file
        }
        self.postings_index = HashMap::new();
    }

    pub fn rebuild_file_chunks_map(&mut self) {
        let mut map: HashMap<i64, Vec<u32>> = HashMap::new();
        for (i, c) in self.chunks.iter().enumerate() {
            if c.file_id != DEAD_CHUNK {
                map.entry(c.file_id).or_default().push(i as u32);
            }
        }
        self.file_chunks = map;
    }

    /// Read a single chunk's text from `chunks.text` by chunk_id.
    pub fn get_chunk_text(&self, chunk_id: u32) -> String {
        let cid = chunk_id as usize;
        if cid >= self.chunks.len() || cid + 1 >= self.text_offsets.len() {
            return String::new();
        }
        let start = self.text_offsets[cid];
        let end = self.text_offsets[cid + 1];
        if start >= end {
            return String::new();
        }
        let path = match chunks_text_path() {
            Ok(p) => p,
            Err(_) => return String::new(),
        };
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => return String::new(),
        };
        use std::io::{Seek, Read, SeekFrom};
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let len = (end - start) as usize;
        let mut buf = vec![0u8; len];
        if file.read_exact(&mut buf).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    /// Read all chunk texts sequentially (for embed_all).
    pub fn read_all_texts(&self) -> Vec<String> {
        let path = match chunks_text_path() {
            Ok(p) => p,
            Err(_) => return vec![String::new(); self.chunks.len()],
        };
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(_) => return vec![String::new(); self.chunks.len()],
        };
        let mut result = Vec::with_capacity(self.chunks.len());
        for i in 0..self.chunks.len() {
            if i + 1 >= self.text_offsets.len() {
                result.push(String::new());
                continue;
            }
            let start = self.text_offsets[i] as usize;
            let end = self.text_offsets[i + 1] as usize;
            if start >= end || end > bytes.len() {
                result.push(String::new());
            } else {
                result.push(String::from_utf8_lossy(&bytes[start..end]).into_owned());
            }
        }
        result
    }

    /// Read texts for chunks [start, end) using file seek — avoids loading
    /// the entire chunks.text into memory. Returns one String per chunk.
    /// Dead chunks (file_id==0 or empty text) get String::from(" ").
    pub fn read_texts_batch(&self, start: usize, end: usize) -> Vec<String> {
        use std::io::{Read, Seek, SeekFrom};
        let path = match chunks_text_path() {
            Ok(p) => p,
            Err(_) => return vec![String::new(); end - start],
        };
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => return vec![String::new(); end - start],
        };
        let mut result = Vec::with_capacity(end - start);
        for i in start..end {
            if i + 1 >= self.text_offsets.len() {
                result.push(String::new());
                continue;
            }
            let s = self.text_offsets[i];
            let e = self.text_offsets[i + 1];
            if s >= e {
                result.push(String::new());
                continue;
            }
            if file.seek(SeekFrom::Start(s)).is_err() {
                result.push(String::new());
                continue;
            }
            let mut buf = vec![0u8; (e - s) as usize];
            if file.read_exact(&mut buf).is_err() {
                result.push(String::new());
                continue;
            }
            result.push(String::from_utf8_lossy(&buf).into_owned());
        }
        result
    }

    /// Append a file's chunks to the index.
    /// In mmap mode, postings go to delta HashMap (not main mmap).
    pub fn add_file(&mut self, file_id: i64, texts: &[String]) {
        // Write texts to disk first, then update memory with pre-computed offsets
        let offsets = match append_texts_to_disk(texts) {
            Some(o) => o,
            None => return,
        };
        self.add_file_with_prewritten(file_id, texts, &offsets);
    }

    /// Add file's chunks to in-memory index using pre-written disk offsets.
    /// The caller must have already appended the texts to chunks.text via
    /// `append_texts_to_disk()` and provides the per-chunk start offsets.
    /// This method does NO disk I/O — safe to call while holding the write lock briefly.
    pub fn add_file_with_prewritten(
        &mut self,
        file_id: i64,
        texts: &[String],
        chunk_offsets: &[u64],
    ) {
        self.add_file_with_prewritten_scored(file_id, texts, chunk_offsets, false)
    }

    /// 信息密度漏斗版本：`vector_ok` = 该文件 value_score ≥ VECTOR_PASS，
    /// chunk 落盘时携带，embed 据此写空向量标记（不进语义搜索）。
    pub fn add_file_with_prewritten_scored(
        &mut self,
        file_id: i64,
        texts: &[String],
        chunk_offsets: &[u64],
        vector_ok: bool,
    ) {
        if chunk_offsets.len() != texts.len() {
            eprintln!(
                "add_file_with_prewritten: offset/text length mismatch ({} vs {})",
                chunk_offsets.len(),
                texts.len()
            );
            return;
        }
        let mmap_mode = self.postings_mmap.is_some();
        if !mmap_mode {
            self.ensure_indexing_mode();
        }

        // The first chunk's offset is the base (current end of chunks.text).
        let base = chunk_offsets.first().copied().unwrap_or(0);

        // Ensure text_offsets has sentinel: length = chunks.len() + 1
        if self.text_offsets.is_empty() {
            self.text_offsets.push(base);
        }
        while self.text_offsets.len() < self.chunks.len() {
            self.text_offsets.insert(self.text_offsets.len() - 1, base);
        }
        if self.text_offsets.len() == self.chunks.len() {
            self.text_offsets.push(base);
        }

        let mut ids = Vec::with_capacity(texts.len());
        for (seq, text) in texts.iter().enumerate() {
            let chunk_id = self.chunks.len() as u32;
            let char_len = text.chars().count() as u32;

            let start_offset = chunk_offsets[seq];
            let new_end = start_offset + text.len() as u64;

            // Insert start_offset before sentinel
            let sentinel_idx = self.chunks.len();
            self.text_offsets.insert(sentinel_idx, start_offset);

            self.chunks.push(ChunkRec {
                file_id,
                seq: seq as i64,
                char_len,
                vector_ok,
            });

            // Update sentinel at new chunks.len()
            let new_sentinel_idx = self.chunks.len();
            if new_sentinel_idx < self.text_offsets.len() {
                self.text_offsets[new_sentinel_idx] = new_end;
            } else {
                self.text_offsets.push(new_end);
            }

            if mmap_mode {
                index_bigrams(&mut self.postings_delta, text, chunk_id);
            } else {
                index_bigrams(&mut self.postings, text, chunk_id);
            }
            ids.push(chunk_id);
        }
        self.file_chunks.insert(file_id, ids);
    }

    /// Remove a file's chunks (postings cleaned, chunks marked dead).
    /// In mmap mode, skips ensure_indexing_mode() — just marks chunks dead.
    /// Dead chunks are naturally filtered by search (file_id=0 not in meta.files).
    pub fn remove_file(&mut self, file_id: i64) {
        let mmap_mode = self.postings_mmap.is_some();
        if !mmap_mode {
            self.ensure_indexing_mode();
        }
        let Some(ids) = self.file_chunks.remove(&file_id) else {
            return;
        };
        for cid in &ids {
            if !mmap_mode {
                // Only clean postings in HashMap mode (can't modify mmap)
                for postings in self.postings.values_mut() {
                    postings.retain(|p| p.chunk_id != *cid);
                }
            }
            if let Some(c) = self.chunks.get_mut(*cid as usize) {
                c.file_id = DEAD_CHUNK;
                c.char_len = 0;
            }
            let ci = *cid as usize;
            if ci + 1 < self.text_offsets.len() {
                self.text_offsets[ci + 1] = self.text_offsets[ci];
            }
        }
        if !mmap_mode {
            self.postings.retain(|_, v| !v.is_empty());
        }
    }

    /// Remove old chunks + append new ones.
    pub fn replace_file(&mut self, file_id: i64, texts: &[String]) {
        self.remove_file(file_id);
        self.add_file(file_id, texts);
    }

    /// Compact: remove dead chunks, rebuild chunks.text, remap chunk_ids.
    pub fn compact(&mut self) {
        self.ensure_indexing_mode();
        if !self.chunks.iter().any(|c| c.file_id == DEAD_CHUNK) {
            return;
        }

        let path = match chunks_text_path() {
            Ok(p) => p,
            Err(_) => return,
        };
        let old_bytes = std::fs::read(&path).unwrap_or_default();

        let tmp = path.with_extension("tmp");
        use std::io::{Write, Seek};
        let mut new_file = match std::fs::File::create(&tmp) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("compact: create temp chunks.text failed: {e}");
                return;
            }
        };

        let mut remap: HashMap<u32, u32> = HashMap::new();
        let mut new_chunks: Vec<ChunkRec> = Vec::new();
        let mut new_offsets: Vec<u64> = Vec::new();
        new_offsets.push(0);

        for (old, c) in self.chunks.iter().enumerate() {
            if c.file_id == DEAD_CHUNK {
                continue;
            }
            remap.insert(old as u32, new_chunks.len() as u32);

            let start = if old < self.text_offsets.len() {
                self.text_offsets[old] as usize
            } else {
                0
            };
            let end = if old + 1 < self.text_offsets.len() {
                self.text_offsets[old + 1] as usize
            } else {
                start
            };
            let text_bytes = if start < end && end <= old_bytes.len() {
                &old_bytes[start..end]
            } else {
                &[][..]
            };

            let offset = new_file.stream_position().unwrap_or(0);
            let _ = new_file.write_all(text_bytes);
            new_offsets.push(offset + text_bytes.len() as u64);

            new_chunks.push(c.clone());
        }
        let _ = new_file.flush();
        drop(new_file);

        let _ = std::fs::rename(&tmp, &path);

        for postings in self.postings.values_mut() {
            for p in postings.iter_mut() {
                if let Some(&np) = remap.get(&p.chunk_id) {
                    p.chunk_id = np;
                }
            }
        }
        self.postings.retain(|_, v| !v.is_empty());

        self.chunks = new_chunks;
        self.text_offsets = new_offsets;

        let mut map: HashMap<i64, Vec<u32>> = HashMap::new();
        for (i, c) in self.chunks.iter().enumerate() {
            map.entry(c.file_id).or_default().push(i as u32);
        }
        self.file_chunks = map;
    }
}

/// Migrate old index format (ChunkRec with text) to Plan B format.
fn migrate_old_format(bytes: &[u8]) -> Result<BigramIndex> {
    #[derive(Deserialize)]
    struct LegacyChunk {
        file_id: i64,
        seq: i64,
        text: String,
    }
    #[derive(Deserialize)]
    struct LegacyIndex {
        chunks: Vec<LegacyChunk>,
        postings: HashMap<String, Vec<Posting>>,
    }

    let old: LegacyIndex = match bincode::deserialize(bytes) {
        Ok(v) => v,
        Err(e) => {
            // Unparseable & not v2/v3 magic: try the .bak before giving up.
            let bak = index_path()?.with_extension("bin.bak");
            if bak.exists() {
                let bak_bytes = std::fs::read(&bak)?;
                if !bak_bytes.is_empty() && bak_bytes[0] == BigramIndex::VERSION_V3 {
                    eprintln!(
                        "index.bin unparseable ({e}); loading index.bin.bak ({} bytes)",
                        bak_bytes.len()
                    );
                    let mut idx: BigramIndex = bincode::deserialize(&bak_bytes[1..])
                        .context("index.bin.bak deserialization failed")?;
                    idx.rebuild_file_chunks_map();
                    if idx.text_offsets.len() != idx.chunks.len() + 1 {
                        let ct_path = chunks_text_path()?;
                        let file_size =
                            std::fs::metadata(&ct_path).map(|m| m.len()).unwrap_or(0);
                        idx.text_offsets.clear();
                        idx.text_offsets.resize(idx.chunks.len() + 1, 0);
                        idx.text_offsets[idx.chunks.len()] = file_size;
                    }
                    idx.load_postings_disk()?;
                    idx.load_delta();
                    return Ok(idx);
                }
            }
            return Err(anyhow::anyhow!(
                "index.bin deserialization failed (neither new nor legacy format): {e}"
            ));
        }
    };

    eprintln!(
        "migrating legacy index: {} chunks, extracting texts to chunks.text...",
        old.chunks.len()
    );

    let ct_path = chunks_text_path()?;
    use std::io::Write;
    let mut file = std::fs::File::create(&ct_path)?;

    let mut chunks = Vec::with_capacity(old.chunks.len());
    let mut text_offsets = Vec::with_capacity(old.chunks.len() + 1);
    let mut offset: u64 = 0;

    for c in &old.chunks {
        let char_len = c.text.chars().count() as u32;
        let text_bytes = c.text.as_bytes();
        let _ = file.write_all(text_bytes);
        text_offsets.push(offset);
        offset += text_bytes.len() as u64;
        chunks.push(ChunkRec {
            file_id: c.file_id,
            seq: c.seq,
            char_len,
            // Legacy index has no density info — assume vector-tier; a
            // subsequent Phase-1 rescan re-scores and corrects it.
            vector_ok: true,
        });
    }
    text_offsets.push(offset);
    let _ = file.flush();
    drop(file);

    let mut idx = BigramIndex {
        chunks,
        postings: old.postings,
        text_offsets,
        file_chunks: HashMap::new(),
        postings_index: HashMap::new(),
        postings_mmap: None,
        postings_delta: HashMap::new(),
    };
    idx.rebuild_file_chunks_map();
    idx.save()?;
    eprintln!("migration complete: index.bin shrunk, chunks.text created");
    Ok(idx)
}

/// Index consecutive char bigrams of a chunk (lowercased); pure-punct pairs skipped.
pub fn index_bigrams(postings: &mut HashMap<String, Vec<Posting>>, text: &str, chunk_id: u32) {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    if chars.len() < 2 {
        return;
    }
    let mut counts: HashMap<String, u32> = HashMap::new();
    for w in chars.windows(2) {
        if !(w[0].is_alphanumeric() || w[1].is_alphanumeric()) {
            continue;
        }
        let bg: String = w.iter().collect();
        *counts.entry(bg).or_insert(0) += 1;
    }
    for (bg, c) in counts {
        postings
            .entry(bg)
            .or_default()
            .push(Posting { chunk_id, count: c });
    }
}
