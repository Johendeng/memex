//! Duplicate file detection and cleanup.
//!
//! Scan: group files by size → compute SHA-256 for same-size groups →
//!   group by hash → groups with >1 copy are "duplicate groups"
//! Clean: for each group, keep the shallowest path, delete the rest,
//!   remove from index, tag the keeper with "重要度 / 高频·N份",
//!   set dup_count in Meta for search weight boost.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::Result;
use sha2::{Digest, Sha256};

use crate::store::{BigramIndex, Meta, TagRec};

#[cfg(test)]
use crate::store::{ConfidenceRec, FileRec, FolderRec};

// ---- response types ----

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DupFile {
    pub file_id: i64,
    pub path: String,
    pub depth: usize,
    pub size: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DupGroup {
    pub hash: String,
    pub file_name: String,
    pub copies: Vec<DupFile>,
    pub keep_file_id: i64,
    pub savings_bytes: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScanResult {
    pub groups: Vec<DupGroup>,
    pub total_groups: usize,
    pub total_dup_files: usize,
    pub total_savings_bytes: u64,
}

#[derive(Debug, serde::Serialize)]
pub struct CleanResult {
    pub deleted_files: usize,
    pub freed_bytes: u64,
    pub tagged_files: usize,
    pub errors: Vec<String>,
}

// ---- cleanup safety: only standalone document files may be deduplicated ----
//
// 重复清理会直接 `remove_file`，而索引里包含 dll/exe/json/html/图片等可能是
// 软件运行依赖的文件（node_modules、site-packages、程序目录里的资源）。把
// 所有被索引文件都当清理候选，曾误删软件关联文件。这里用白名单严格收窄：
// 只有"内容即文档、不参与程序运行"的格式才允许进入扫描与清理候选。

/// 允许清理的文档扩展名。刻意比索引过滤器更保守：
/// - 不含 json/html/htm/csv（可能是程序配置或数据）
/// - 不含任何图片/音视频（可能是程序资源）
/// - 不含 exe/dll/so/lib/py/js/rs/... （代码与运行依赖）
const DEDUP_SAFE_EXTS: &[&str] = &[
    // 办公文档
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx",
    "odt", "ods", "odp", "rtf", "wps",
    // 纯文本知识文档
    "txt", "md", "markdown", "rst", "org", "epub", "mobi",
];

/// 路径分段以这些片段**开头**时一律跳过 —— 即使后缀是文档，也可能属于软件
/// 安装/依赖目录（这些目录里的 README/LICENSE/示例文档被删同样会破坏软件）。
/// 前缀匹配（不是整段相等）：1.3.1 曾用整段相等，结果 `miniconda` 挡不住
/// 实际目录名 `miniconda3`，生产缓存里混进了 143 个副本的 conda 文档。
const DEDUP_UNSAFE_PATH_PARTS: &[&str] = &[
    "node_modules", "site-packages", "dist-packages",
    "program files", "windows", "system32",
    "miniconda", "anaconda", "conda", "envs",
    "venv", ".venv", "virtualenv", "env",
    "vendor", ".git", "target", "build", "dist",
];

/// 软件目录标记：出现这些子目录说明这是一个安装/运行时目录树
/// （miniconda3 根 = python.exe + Scripts/Lib/；JDK 根 = bin/lib/conf/include）。
const SOFTWARE_MARKER_DIRS: &[&str] = &[
    "bin", "lib", "lib64", "include", "share", "scripts",
    "site-packages", "dist-packages", "plugins", "conda-meta", "jmods",
];

/// 软件二进制扩展名：安装/运行时目录里与文档混放的程序本体。
const SOFTWARE_BINARY_EXTS: &[&str] = &[
    "exe", "dll", "so", "pyd", "dylib", "sys", "jar", "msi",
];

/// 程序资源文件扩展名：模型权重、数据文件等。一个目录里出现 ≥2 个，
/// 说明它是程序资源目录（如 models/ocr = det.rten + rec.rten + dict.txt），
/// 其中的"文档"（OCR 字典是 .txt）是程序数据，不是独立文档。生产实例
/// 曾差点因此删掉自己的 OCR 字典（开发仓库副本 vs 安装目录副本成组）。
const PROGRAM_RESOURCE_EXTS: &[&str] = &[
    "rten", "onnx", "pt", "pth", "param", "dat", "model", "tflite",
    "engine", "weights", "bin", "dll", "exe", "so", "pyd", "jar",
];

/// 该文件是否允许进入重复扫描/清理候选。
pub fn is_dedup_safe(path: &str, ext: &str) -> bool {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    if !DEDUP_SAFE_EXTS.contains(&ext.as_str()) {
        return false;
    }
    let norm = path.replace('\\', "/").to_ascii_lowercase();
    if DEDUP_UNSAFE_PATH_PARTS
        .iter()
        .any(|part| norm.split('/').any(|seg| seg.starts_with(part)))
    {
        return false;
    }
    !in_software_tree(&norm)
}

// ---- software directory detection (plan B) ----
//
// 黑名单是打地鼠：1.3.1 靠名单，生产上仍扫出 DevEco/cmake/WXWork/jbr 的
// 自带文档（约 250 个副本）。这里改判据：一个目录**看起来像软件目录**，
// 其下所有文件就不是独立文档，无论后缀。
//
// 误伤的不对称性：误判"排除"只损失一次去重机会；误判"放行"可能删掉
// 程序依赖。所以整组规则宁可偏保守。

/// 路径分段是否是"版本号段"：ASCII、且满足以下之一
/// - `名字-1.2` 形态：连字符后至少两个带点的数字（`cmake-3.17.0-rc3`、
///   `python-3.13.13-h39c999c_100` ✓；`报告-v2`、`v2-final` ✗ —— 只有一个
///   数字、无点）
/// - 整段纯点分数字（`3.10`、`5.0.13.8035` ✓；`2024`、`2` ✗ —— 单段不算）
/// 含任何非 ASCII（中文目录名）直接不匹配。
fn is_version_segment(seg: &str) -> bool {
    if seg.is_ascii() {
        // 整段纯点分数字：至少 2 段，每段至少 1 位数字
        let dotted: Vec<&str> = seg.split('.').collect();
        if dotted.len() >= 2 && dotted.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            return true;
        }
        // `名字-数字.数字` 起头：第一个 `-` 后的段以 `N.N` 开头
        if let Some((_, rest)) = seg.split_once('-') {
            let after: Vec<&str> = rest.split('.').collect();
            if after.len() >= 2
                && after[0].chars().all(|c| c.is_ascii_digit()) && !after[0].is_empty()
                && after[1].chars().all(|c| c.is_ascii_digit()) && !after[1].is_empty()
            {
                return true;
            }
        }
    }
    false
}

/// 探测结果缓存（目录 → 是否软件目录）。每次扫描开始清空；探测一个
/// 目录只 readdir 一次，祖先链上同一目录被多个文件共享时不重复 IO。
fn software_dir_cache() -> &'static Mutex<std::collections::HashMap<String, bool>> {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<String, bool>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 目录是否是"软件目录"。一次 readdir，数二进制文件与标记子目录：
/// - ≥2 个二进制，或
/// - ≥1 二进制 且 ≥1 标记子目录，或
/// - ≥2 标记子目录
/// 单个 exe 不算：用户随手存的安装包不会连累整个 Downloads 目录的文档；
/// 真实软件树（miniconda3 根 = python.exe + pythonw.dll + Scripts/）轻松
/// 满足阈值。JDK 根（bin/lib/conf/include，无直接 exe）由标记子目录命中。
fn is_software_dir(dir: &str) -> bool {
    if let Ok(cache) = software_dir_cache().lock() {
        if let Some(&v) = cache.get(dir) {
            return v;
        }
    }
    let mut binaries = 0usize;
    let mut markers = 0usize;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if e.path().is_dir() {
                if SOFTWARE_MARKER_DIRS.contains(&name.as_str()) {
                    markers += 1;
                }
            } else if let Some(ext) = name.rsplit('.').next() {
                if name.contains('.') && SOFTWARE_BINARY_EXTS.contains(&ext) {
                    binaries += 1;
                }
            }
        }
    }
    let is_sw = binaries >= 2 || (binaries >= 1 && markers >= 1) || markers >= 2;
    if let Ok(mut cache) = software_dir_cache().lock() {
        cache.insert(dir.to_string(), is_sw);
    }
    is_sw
}

/// `norm_path`（正斜杠、小写、含文件名）是否位于软件目录树内。
/// - 祖先链（不含文件自身目录、不含盘符根）上有任一软件目录 → 排除。
///   `miniconda3/python.exe` 是 `Lib/email/x.rst` 的祖先，命中；
///   Downloads 里的 `install.exe` 和 `报告.pdf` 同级，不命中。
///   盘符根（`C:/`）跳过：根目录几乎必然躺着几个 exe/系统文件
///   （hiberfil 等），从根探测会把整个盘都判成软件树。
/// - 文件自身目录是版本号目录（`tool-1.2.3/使用说明.pdf`，便携软件
///   文档与 exe 同级）且该目录本身是软件目录 → 排除。
///   版本号永不单独触发 —— 这是唯一的误伤面，已被"且是软件目录"锁死。
fn in_software_tree(norm_path: &str) -> bool {
    let segments: Vec<&str> = norm_path.split('/').collect();
    if segments.len() < 3 {
        return false;
    }
    // 祖先链：第二层（跳过盘符根）逐级到文件的父目录
    let mut ancestor = String::new();
    ancestor.push_str(segments[0]);
    for seg in &segments[1..segments.len() - 1] {
        ancestor.push('/');
        ancestor.push_str(seg);
        if is_software_dir(&ancestor) {
            return true;
        }
    }
    // 自身目录兜底一：版本号目录 + 软件目录，二者同时满足
    if let Some(&dir_seg) = segments.get(segments.len() - 2) {
        if is_version_segment(dir_seg) {
            if is_software_dir(&ancestor) {
                return true;
            }
        }
    }
    // 自身目录兜底二：程序资源目录（≥2 个模型/数据/二进制与文档同目录）。
    // 祖先探测看不见这种目录（models/ocr 上层没有任何标记），只有看
    // 文件自己的左邻右舍才能识别。
    if is_program_resource_dir(&ancestor) {
        return true;
    }
    false
}

/// 文件所在目录是否是程序资源目录：≥2 个资源文件（模型/数据/二进制）
/// 与文档同目录。models/ocr（det.rten + rec.rten + dict.txt）命中；
/// 普通文档目录（几个 .pdf + 一个 .docx）不会。目录探测结果同样缓存。
fn is_program_resource_dir(dir: &str) -> bool {
    if let Ok(cache) = software_dir_cache().lock() {
        if let Some(&v) = cache.get(dir) {
            return v;
        }
    }
    let mut resources = 0usize;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if let Some((_, ext)) = name.rsplit_once('.') {
                if PROGRAM_RESOURCE_EXTS.contains(&ext) {
                    resources += 1;
                }
            }
        }
    }
    let is_res = resources >= 2;
    if let Ok(mut cache) = software_dir_cache().lock() {
        cache.insert(dir.to_string(), is_res);
    }
    is_res
}

/// 每次扫描开始前清空探测缓存（目录内容可能已变化）。
pub fn clear_software_dir_cache() {
    if let Ok(mut cache) = software_dir_cache().lock() {
        cache.clear();
    }
}

// ---- helpers ----

fn path_depth(path: &str) -> usize {
    path.chars().filter(|&c| c == '\\' || c == '/').count()
}

fn file_hash(path: &str) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let hash = hasher.finalize();
    // Full 128-bit hex (64 chars) — matches user spec: content-exact SHA-256
    Ok(format!("{:x}", hash))
}

fn full_path(meta: &Meta, file_id: i64) -> Option<String> {
    let file = meta.files.iter().find(|f| f.id == file_id)?;
    let folder = meta.folders.iter().find(|fo| fo.id == file.folder_id)?;
    Some(format!("{}/{}", folder.path, file.rel_path))
}

// ---- scan ----

/// Build (file_id, size, full_path) snapshot from Meta — call under lock, then drop lock.
/// 只纳入白名单文档，且排除软件依赖目录 —— 这是所有扫描/清理路径的统一入口。
pub fn snapshot(meta: &Meta) -> Vec<(i64, u64, String)> {
    // 目录内容可能已变化（软件安装/卸载），每次快照清空探测缓存
    clear_software_dir_cache();
    meta.files
        .iter()
        .filter_map(|f| {
            if f.size == 0 {
                return None;
            }
            let p = full_path(meta, f.id)?;
            if !is_dedup_safe(&p, &f.ext) {
                return None;
            }
            Some((f.id, f.size, p))
        })
        .collect()
}

/// Scan from a pre-built snapshot — NO lock needed, safe to call after dropping the Meta guard.
pub fn scan_files(files: &[(i64, u64, String)]) -> Result<ScanResult> {
    // Phase 1: group by file size (instant — no disk reads)
    let mut size_groups: HashMap<u64, Vec<usize>> = HashMap::new(); // size → indices into files
    for (i, (_, size, _)) in files.iter().enumerate() {
        size_groups.entry(*size).or_default().push(i);
    }

    // Phase 2: compute SHA-256 only for same-size groups (dedup candidates)
    let mut hash_groups: HashMap<String, Vec<i64>> = HashMap::new();
    // Publish progress: total candidates first (after size grouping), then
    // increment as each candidate is hashed. Cheap atomics, no lock.
    let candidates: Vec<usize> = size_groups
        .values()
        .flat_map(|v| v.iter().copied())
        .filter(|&i| size_groups[&files[i].1].len() >= 2)
        .collect();
    reset_progress(candidates.len() as u64);
    for &i in &candidates {
        let (fid, _, path) = &files[i];
        match file_hash(path) {
            Ok(h) => {
                hash_groups.entry(h).or_default().push(*fid);
            }
            Err(_) => continue,
        }
        HASH_DONE.fetch_add(1, Ordering::Relaxed);
    }

    // Phase 3: build DupGroups for groups with >1 copy
    let mut groups = Vec::new();
    let mut total_dup_files = 0usize;
    let mut total_savings_bytes = 0u64;

    // Build file_id → (size, path) lookup
    let file_map: HashMap<i64, (u64, &str)> =
        files.iter().map(|(fid, sz, p)| (*fid, (*sz, p.as_str()))).collect();

    for (hash, file_ids) in &hash_groups {
        if file_ids.len() < 2 {
            continue;
        }

        let mut copies: Vec<DupFile> = file_ids
            .iter()
            .filter_map(|&fid| {
                let (size, path) = *file_map.get(&fid)?;
                Some(DupFile {
                    file_id: fid,
                    depth: path_depth(path),
                    path: path.to_string(),
                    size,
                })
            })
            .collect();

        copies.sort_by(|a, b| a.depth.cmp(&b.depth).then(a.path.cmp(&b.path)));

        if copies.len() < 2 {
            continue;
        }

        let keep_file_id = copies[0].file_id;
        let savings_bytes = copies[1..].iter().map(|c| c.size).sum();

        let file_name = file_map
            .get(&keep_file_id)
            .map(|(_, p)| {
                Path::new(p)
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.to_string())
            })
            .unwrap_or_default();

        total_dup_files += copies.len() - 1;
        total_savings_bytes += savings_bytes;

        groups.push(DupGroup {
            hash: hash.clone(),
            file_name,
            copies,
            keep_file_id,
            savings_bytes,
        });
    }

    groups.sort_by(|a, b| b.savings_bytes.cmp(&a.savings_bytes));
    let total_groups = groups.len();

    Ok(ScanResult {
        groups,
        total_groups,
        total_dup_files,
        total_savings_bytes,
    })
}

/// Legacy entry — retained for tests; cmd_dedup_scan goes through
/// try_cached_scan / spawn_scan in httpd.rs.
pub fn scan(meta: &Meta) -> Result<ScanResult> {
    let snap = snapshot(meta);
    scan_files(&snap)
}

// ---- shared scan state (progress + result cache, server lifetime) ----
//
// One scan at a time: a second cmd_dedup_scan while one is running returns
// the live progress instead of starting a concurrent SHA-256 pass. A finished
// scan is cached; a fingerprint of Meta (file count + last file id) detects
// whether the index changed since, so the cache is reused (ms) or invalidated.

/// Hashing progress counters for the running scan (monotonic).
pub static HASH_DONE: AtomicU64 = AtomicU64::new(0);
pub static HASH_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Set while exactly one background cmd_dedup_scan thread is hashing.
pub static SCAN_RUNNING: AtomicBool = AtomicBool::new(false);

pub struct ScanCache {
    /// Fingerprint of the Meta snapshot the cached result was computed from
    /// (see `meta_fingerprint`). Detects "did anything scan-relevant change?".
    pub fingerprint: ScanFp,
    pub result: ScanResult,
}

static SCAN_CACHE: Mutex<Option<ScanCache>> = Mutex::new(None);

/// On-disk form of the scan cache. The in-memory cache is process-local, so a
/// restart would otherwise wipe it and force a full SHA-256 pass on the next
/// `cmd_dedup_scan`. Persist it keyed by the same fingerprint so an unchanged
/// index can serve the cached result in milliseconds across restarts.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct ScanCacheFile {
    /// 缓存格式版本。旧版本缓存可能含非安全候选（v1 无白名单；v2 的
    /// 整段匹配黑名单漏掉 miniconda3/DevEco/cmake 等软件目录）——升级后
    /// 必须丢弃，否则会展示并允许清理危险候选。
    /// `#[serde(default)]` 让缺字段的旧缓存反序列化为 0 ≠ 当前版本 → 被拒。
    #[serde(default)]
    version: u32,
    fingerprint: ScanFp,
    result: ScanResult,
}

const SCAN_CACHE_VERSION: u32 = 3;

fn cache_path() -> std::path::PathBuf {
    crate::config::data_dir().join("dedup_scan_cache.json")
}

/// Load the persisted cache at startup. Only install it if its fingerprint
/// still matches the current Meta — a stale cache from a different index is
/// dropped (and removed from disk so it can't be loaded again next time).
/// Any failure is non-fatal: the worst case is one fresh scan.
pub fn load_scan_cache(meta: &Meta) {
    let loaded: Option<ScanCacheFile> = std::fs::read(cache_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    if let Some(c) = loaded {
        if c.version == SCAN_CACHE_VERSION && c.fingerprint == meta_fingerprint(meta) {
            if let Ok(mut guard) = SCAN_CACHE.lock() {
                *guard = Some(ScanCache { fingerprint: c.fingerprint, result: c.result });
                return;
            }
        }
    }
    let _ = std::fs::remove_file(cache_path());
}

/// Persist the cache under the lock so concurrent writers can't interleave.
/// Write to a temp file then rename (atomic on Windows) to avoid a half-written
/// JSON file if the process is killed mid-write.
fn persist_cache(fp: ScanFp, result: &ScanResult) {
    if let Ok(bytes) = serde_json::to_vec(&ScanCacheFile {
        version: SCAN_CACHE_VERSION,
        fingerprint: fp,
        result: result.clone(),
    }) {
        let path = cache_path();
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Fingerprint of the parts of Meta that affect a dedup scan:
/// (file_count, multiset hash of every (file_id, size) pair).
/// Deliberately insensitive to everything else — embedding, tag edits and
/// confidence reports rewrite meta.json frequently and reorder `files`
/// without changing any (file_id, size) pair, and must NOT invalidate the
/// scan cache (they once did, via (files.len, last file_id, tags.len): a
/// reorder alone changed "last file_id" and wiped the cache every few
/// seconds during embedding).
pub type ScanFp = (u64, u64);

pub fn meta_fingerprint(meta: &Meta) -> ScanFp {
    // Multiset hash of (id, size) pairs: per-element hash summed mod 2^64 —
    // order-independent (index rebuilds reorder `files`), duplicates don't
    // cancel (unlike XOR), O(files), ~1ms for 1M entries.
    let mut count = 0u64;
    let mut acc: u64 = 0;
    for f in &meta.files {
        // FNV-1a of the pair, then splitmix64 finalizer for strong avalanche,
        // so sums of similar elements differ and stay well distributed.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        h = (h ^ (f.id as u64)).wrapping_mul(0x0000_0100_0000_01b3);
        h = (h ^ f.size).wrapping_mul(0x0000_0100_0000_01b3);
        h ^= h >> 30;
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^= h >> 31;
        acc = acc.wrapping_add(h);
        count += 1;
    }
    // Deliberately NO tag-count term: auto-tagging (memories) and dedup clean
    // tags rewrite `tags` continuously without touching any (id, size) pair.
    // A clean also removes files, which changes the multiset on its own.
    (count, acc)
}

/// Is the index currently being rewritten (embedding or reindexing)?
/// While true, meta.json churns and a fresh scan's cache would be
/// invalidated almost immediately — callers serve the cache (fresh or
/// stale) instead of degrading to empty results.
pub fn index_updating() -> bool {
    crate::embed::EMBED_IN_PROGRESS.load(Ordering::Relaxed)
        || crate::indexer::PROGRESS_PHASE.load(Ordering::Relaxed) != 0
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanStatus {
    /// true while the background scan thread owns the run and the cache is
    /// not yet fresh (its fingerprint does not match current Meta)
    pub scanning: bool,
    /// files hashed so far / total hash candidates (0/0 before phase 1)
    pub hashed: u64,
    pub hash_total: u64,
    /// cached result fingerprint matches current Meta → result is fresh
    pub from_cache: bool,
    /// result is a stale cache (fingerprint mismatch), served because the
    /// index is being updated (embedding/reindex) and a fresh scan would be
    /// invalidated in seconds — the UI marks it "结果可能过期"
    pub stale: bool,
    pub result: Option<ScanResult>,
}

/// Try to take the cached result if its fingerprint matches `meta`.
pub fn try_cached_scan(meta: &Meta) -> Option<ScanResult> {
    let guard = SCAN_CACHE.lock().ok()?;
    match guard.as_ref() {
        Some(c) if c.fingerprint == meta_fingerprint(meta) => Some(c.result.clone()),
        _ => None,
    }
}

/// Peek at the cached result regardless of freshness, with its staleness.
/// Used while the index is being updated (embedding/reindex): the cached
/// result's fingerprint rarely still matches under the churn, but the data
/// it was computed from is still the last full snapshot — serving it marked
/// `stale` beats degrading to "no results" until the update finishes.
pub fn peek_cached_scan(meta: &Meta) -> Option<(ScanResult, bool)> {
    let guard = SCAN_CACHE.lock().ok()?;
    guard.as_ref().map(|c| (c.result.clone(), c.fingerprint != meta_fingerprint(meta)))
}

/// Store a scan result with `meta`'s current fingerprint. Called by
/// cmd_dedup_clean after its fresh scan so the cache reflects the
/// post-clean state.
pub fn store_scan_cache(meta: &Meta, result: ScanResult) {
    store_scan_cache_fp(meta_fingerprint(meta), result);
}

/// Store a scan result with the fingerprint of the meta SNAPSHOT it was
/// computed from. Called by the background scan thread: the fingerprint
/// must be taken under the same lock as the snapshot (before the possibly
/// minutes-long hash phase), so concurrent meta rewrites can't key the
/// result to a meta it never saw.
pub fn store_scan_cache_fp(fp: ScanFp, result: ScanResult) {
    if let Ok(mut guard) = SCAN_CACHE.lock() {
        *guard = Some(ScanCache { fingerprint: fp, result: result.clone() });
        // Survive process restarts — otherwise every launch pays a full scan.
        persist_cache(fp, &result);
    }
}

/// Current scan status for polling: cache state + live progress counters.
/// `scanning` is true while the background scan thread owns the run and its
/// result is not yet in the cache (covers the store-in-progress gap between
/// "last file hashed" and "cache stored"). While the index is being updated
/// (embedding/reindex), a fingerprint-mismatching cache is served stale
/// instead of dropped, so polling keeps the last full result on screen.
pub fn scan_status(meta: &Meta) -> ScanStatus {
    let (from_cache, stale, result) = {
        let guard = match SCAN_CACHE.lock() {
            Ok(g) => g,
            Err(_) => return ScanStatus { scanning: false, hashed: 0, hash_total: 0, from_cache: false, stale: false, result: None },
        };
        match guard.as_ref() {
            Some(c) => {
                let fresh = c.fingerprint == meta_fingerprint(meta);
                (fresh, !fresh, Some(c.result.clone()))
            }
            _ => (false, false, None),
        }
    };
    let hashed = HASH_DONE.load(Ordering::Relaxed);
    let hash_total = HASH_TOTAL.load(Ordering::Relaxed);
    let scanning = !from_cache && SCAN_RUNNING.load(Ordering::Relaxed);
    ScanStatus { scanning, hashed, hash_total, from_cache, stale, result }
}

/// Reset progress counters — call from the thread that owns the run.
pub fn reset_progress(total: u64) {
    HASH_DONE.store(0, Ordering::Relaxed);
    HASH_TOTAL.store(total, Ordering::Relaxed);
}

/// Derive the post-clean cached scan from the scan clean ran on: drop the
/// cleaned groups, keep the rest unchanged. No re-hash, no disk reads — the
/// surviving groups were verified moments before the deletion.
pub fn post_clean_result(scan_result: &ScanResult, hashes: &[String]) -> ScanResult {
    let cleaned: std::collections::HashSet<&str> =
        hashes.iter().map(|s| s.as_str()).collect();
    let groups: Vec<DupGroup> = scan_result
        .groups
        .iter()
        .filter(|g| !cleaned.contains(g.hash.as_str()))
        .cloned()
        .collect();
    let total_dup_files = groups.iter().map(|g| g.copies.len() - 1).sum();
    let total_savings_bytes = groups.iter().map(|g| g.savings_bytes).sum();
    ScanResult {
        total_groups: groups.len(),
        groups,
        total_dup_files,
        total_savings_bytes,
    }
}

// ---- clean ----

/// Clean using a pre-computed scan result — avoids re-scanning under lock.
/// Call with locks held; deletion phase is fast (batch retain + chunk marking).
pub fn clean_from_scan(
    meta: &mut Meta,
    idx: &mut BigramIndex,
    scan_result: &ScanResult,
    hashes: &[String],
) -> Result<CleanResult> {
    let mut deleted_files = 0usize;
    let mut freed_bytes = 0u64;
    let mut tagged_files = 0usize;
    let mut errors = Vec::new();
    let requested: std::collections::HashSet<&str> =
        hashes.iter().map(|s| s.as_str()).collect();

    // Collect all file_ids to delete for batch removal
    let mut ids_to_delete: std::collections::HashSet<i64> = std::collections::HashSet::new();

    for group in &scan_result.groups {
        if !requested.contains(group.hash.as_str()) {
            continue;
        }

        let copies = &group.copies;
        if copies.len() < 2 {
            continue;
        }

        let keep_file_id = copies[0].file_id;
        let dup_count = copies.len() as u32;

        // Delete redundant copies from disk (copies[1..])
        // 二次校验：即使清理结果来自旧缓存或被篡改，也绝不删非白名单文档。
        for dup in &copies[1..] {
            if !is_dedup_safe(&dup.path, &dup.path.rsplit('.').next().unwrap_or("")) {
                errors.push(format!("跳过非文档文件（安全策略）: {}", dup.path));
                continue;
            }
            match std::fs::remove_file(&dup.path) {
                Ok(_) => {
                    freed_bytes += dup.size;
                    deleted_files += 1;
                    ids_to_delete.insert(dup.file_id);
                    idx.remove_file(dup.file_id);
                }
                Err(e) => {
                    // Windows os error 5 (拒绝访问) is common on conda pkgs
                    // (hard-linked, Users ACL is RX) and system dirs — explain
                    // why instead of a bare "access denied".
                    let hint = match e.raw_os_error() {
                        Some(5) => "（无删除权限：文件或目录 ACL 只读，常见于 miniconda pkgs / 系统目录，可忽略）",
                        Some(32) => "（文件被占用，关闭相关程序后重试）",
                        _ => "",
                    };
                    errors.push(format!("删除失败 {}: {e} {hint}", dup.path));
                }
            }
        }

        // Tag keeper: dim="重要度", value="高频·N份"
        meta.tags.retain(|t| !(t.file_id == keep_file_id && t.dim == "重要度"));
        meta.tags.push(TagRec {
            file_id: keep_file_id,
            dim: "重要度".to_string(),
            value: format!("高频·{}份", dup_count),
            source: "dedup".to_string(),
            by_agent: None,
            note: Some(format!("原重复{}份，已清理{}份", dup_count, dup_count - 1)),
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs().to_string())
                .unwrap_or_default(),
        });

        // Set dup_count for search weight boost
        meta.dup_counts.insert(keep_file_id, dup_count);

        tagged_files += 1;
    }

    // Batch removal: single-pass retain instead of O(N) per file
    if !ids_to_delete.is_empty() {
        meta.files.retain(|f| !ids_to_delete.contains(&f.id));
        meta.tags.retain(|t| !ids_to_delete.contains(&t.file_id));
        meta.confidence.retain(|c| !ids_to_delete.contains(&c.file_id));
    }

    meta.save()?;
    idx.save()?;

    Ok(CleanResult {
        deleted_files,
        freed_bytes,
        tagged_files,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::TagRec;

    fn mk_meta() -> Meta {
        Meta {
            folders: vec![FolderRec { id: 1, path: "C:/t".to_string(), added_at: "0".to_string() }],
            files: (1..=3)
                .map(|i| FileRec {
                    id: i,
                    folder_id: 1,
                    rel_path: format!("f{i}.bin"),
                    ext: "bin".to_string(),
                    size: (i as u64) * 10,
                    mtime: 0,
                    content_indexed: true,
                    value_score: 50,
                })
                .collect(),
            next_folder_id: 2,
            next_file_id: 4,
            filter_rules: crate::filter::FilterRules::default(),
            tags: vec![],
            confidence: vec![],
            dup_counts: std::collections::HashMap::new(),
        }
    }

    #[test]
    fn old_cache_version_is_rejected() {
        use super::{ScanCacheFile, SCAN_CACHE_VERSION};
        // 旧缓存（无 version 字段）反序列化为 0，必须 ≠ 当前版本。
        let old_json = r#"{"fingerprint":[0,0],"result":{"groups":[],"total_groups":0,"total_dup_files":0,"total_savings_bytes":0}}"#;
        let old: ScanCacheFile = serde_json::from_str(old_json).unwrap();
        assert_eq!(old.version, 0);
        assert_ne!(old.version, SCAN_CACHE_VERSION);
    }

    #[test]
    fn dedup_safety_whitelist() {
        use super::is_dedup_safe;
        // 独立文档：允许
        for (p, e) in [
            ("D:/docs/报告.pdf", "pdf"),
            ("D:/docs/合同.docx", "docx"),
            ("D:/x/表.xlsx", "xlsx"),
            ("D:/x/笔记.md", "md"),
            ("D:/x/readme.txt", "txt"),
        ] {
            assert!(is_dedup_safe(p, e), "should allow {p} ({e})");
        }
        // 程序/配置/代码/图片：拒绝（即使被索引）
        for (p, e) in [
            ("C:/app/lib.dll", "dll"),
            ("C:/app/tool.exe", "exe"),
            ("C:/app/config.json", "json"),
            ("C:/app/page.html", "html"),
            ("C:/app/main.py", "py"),
            ("C:/app/logo.png", "png"),
        ] {
            assert!(!is_dedup_safe(p, e), "should reject {p} ({e})");
        }
    }

    #[test]
    fn dedup_safety_skips_software_dirs_even_for_documents() {
        use super::is_dedup_safe;
        // 后缀是文档，但位于软件依赖/安装目录 → 拒绝
        assert!(!is_dedup_safe("C:/proj/node_modules/pkg/README.md", "md"));
        assert!(!is_dedup_safe("C:/venv/site-packages/foo/dist-info/METADATA.txt", "txt"));
        assert!(!is_dedup_safe("C:/Program Files/App/help/manual.pdf", "pdf"));
        assert!(!is_dedup_safe("C:/Windows/System32/license.rtf", "rtf"));
        // 普通目录下的同名文档仍允许
        assert!(is_dedup_safe("D:/我的文档/README.md", "md"));
    }

    #[test]
    fn version_segment_patterns() {
        use super::is_version_segment;
        // 点分数字目录：≥2 段
        assert!(is_version_segment("3.10"));
        assert!(is_version_segment("5.0.13.8035"));
        assert!(is_version_segment("1.8"));
        assert!(!is_version_segment("2024")); // 单段数字不算
        assert!(!is_version_segment("2"));
        // 名字-数字.数字
        assert!(is_version_segment("cmake-3.17.0-rc3-win64-x64"));
        assert!(is_version_segment("python-3.13.13-h39c999c_100_cp313"));
        assert!(!is_version_segment("报告-v2")); // 单数字无点 + 中文
        assert!(!is_version_segment("v2-final"));
        assert!(!is_version_segment("final"));
        // 目录名含中文 → ASCII 检查直接拒绝，永不误伤
        assert!(!is_version_segment("sdk"));
    }

    #[test]
    fn prefix_blacklist_matches_versioned_dirnames() {
        // 1.3.1 的整段相等挡不住 `miniconda3`（生产缓存混入 143 个 conda
        // 副本的根因）——前缀匹配必须命中。
        assert!(!is_dedup_safe(
            "C:/workspace/env/miniconda3/Lib/email/architecture.rst",
            "rst"
        ));
    }

    #[test]
    fn fingerprint_stable_across_reorders_and_tag_edits() {
        let m = mk_meta();
        let fp = meta_fingerprint(&m);
        // Reordering files (index rebuild does this) must not invalidate.
        let mut reordered = m.clone();
        reordered.files.reverse();
        assert_eq!(meta_fingerprint(&reordered), fp);
        // Tag/confidence/dup_count churn (embedding-era rewrites) must not
        // invalidate: the old (files.len, last file_id, tags.len) flipped on
        // every reorder and every tag push — including via its tags.len term.
        let mut tagged = m.clone();
        tagged.tags.push(TagRec {
            file_id: 1,
            dim: "重要度".to_string(),
            value: "高频·2份".to_string(),
            source: "dedup".to_string(),
            by_agent: None,
            note: None,
            at: "0".to_string(),
        });
        tagged.confidence.push(crate::store::ConfidenceRec {
            file_id: 2,
            score: 0.9,
            at: "0".to_string(),
            status: "verified".to_string(),
            note: None,
        });
        tagged.dup_counts.insert(1, 2);
        assert_eq!(meta_fingerprint(&tagged), fp);
        // value_score rewrites (funnel) must not invalidate.
        let mut scored = m.clone();
        scored.files[0].value_score = 99;
        assert_eq!(meta_fingerprint(&scored), fp);
    }

    #[test]
    fn fingerprint_invalidates_on_file_change() {
        let m = mk_meta();
        let fp = meta_fingerprint(&m);
        // A removed file changes the set → invalidate.
        let mut removed = m.clone();
        removed.files.pop();
        assert_ne!(meta_fingerprint(&removed), fp);
        // A size change changes the set → invalidate.
        let mut resized = m.clone();
        resized.files[0].size += 1;
        assert_ne!(meta_fingerprint(&resized), fp);
        // A swapped-in file with the same (id, size) — the real-world case:
        // rebuild assigns fresh ids → invalidate.
        let mut rebuilt = m.clone();
        for f in &mut rebuilt.files {
            f.id += 100;
        }
        assert_ne!(meta_fingerprint(&rebuilt), fp);
    }

    #[test]
    fn fingerprint_rebuild_same_ids_same_sizes() {
        let m = mk_meta();
        let fp = meta_fingerprint(&m);
        let mut rebuilt = m.clone();
        rebuilt.files[0].content_indexed = false; // phase-1 reindex flip
        rebuilt.files[2].mtime = 123;            // mtime refresh
        // same id+size set under different order → stable
        rebuilt.files.swap(0, 2);
        assert_eq!(meta_fingerprint(&rebuilt), fp);
    }

    #[test]
    fn stale_cache_is_served_via_peek_and_scan_status() {
        let m = mk_meta();
        let result = ScanResult {
            groups: vec![],
            total_groups: 0,
            total_dup_files: 0,
            total_savings_bytes: 0,
        };
        store_scan_cache(&m, result);
        // Fresh: exact fingerprint → not stale.
        let (_, stale) = peek_cached_scan(&m).unwrap();
        assert!(!stale);
        let st = scan_status(&m);
        assert!(st.from_cache);
        assert!(!st.stale);
        assert!(st.result.is_some());
        // File changed: fingerprint mismatch → peek still serves, marked stale.
        let mut m2 = mk_meta();
        m2.files.pop();
        let (r, stale) = peek_cached_scan(&m2).unwrap();
        assert!(stale);
        assert_eq!(r.total_groups, 0);
        let st = scan_status(&m2);
        assert!(!st.from_cache);
        assert!(st.stale);
        assert!(st.result.is_some());
        // try_cached_scan (strict) still refuses a mismatched cache.
        assert!(try_cached_scan(&m2).is_none());
    }

    #[test]
    fn post_clean_result_drops_cleaned_groups() {
        let mk = |hash: &str, size: u64| DupGroup {
            hash: hash.to_string(),
            file_name: "f".to_string(),
            copies: vec![
                DupFile { file_id: 1, path: "a/keep.bin".to_string(), depth: 1, size },
                DupFile { file_id: 2, path: "a/b/dup.bin".to_string(), depth: 2, size },
            ],
            keep_file_id: 1,
            savings_bytes: size,
        };
        let scan = ScanResult {
            groups: vec![mk("aaaa", 100), mk("bbbb", 200)],
            total_groups: 2,
            total_dup_files: 2,
            total_savings_bytes: 300,
        };
        let cleaned = post_clean_result(&scan, &["aaaa".to_string()]);
        assert_eq!(cleaned.total_groups, 1);
        assert_eq!(cleaned.groups[0].hash, "bbbb");
        assert_eq!(cleaned.total_dup_files, 1);
        assert_eq!(cleaned.total_savings_bytes, 200);
        // original untouched
        assert_eq!(scan.total_groups, 2);
    }
}
