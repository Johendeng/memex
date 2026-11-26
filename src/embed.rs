//! bge-small-zh-v1.5 语义嵌入（直接 ort load-dynamic → ONNX Runtime）。
//!
//! 模型文件放在 `models/bge-small-zh-v1.5/` 目录下（手动下载，不走 hf-hub）：
//!   - onnx/model.onnx (~91MB)
//!   - tokenizer.json
//!   - config.json
//!   - special_tokens_map.json
//!   - tokenizer_config.json
//!
//! ort 使用 `load-dynamic` 特性，运行时从 exe 同目录加载 `onnxruntime.dll`。
//!
//! 为什么不用 fastembed（v1.2.1 起）：它把 ONNX intra-op 线程硬编码为
//! `available_parallelism()`（全部逻辑核），且公共 API 无任何线程数配置。
//! 在 32 核机器上向量重建会吃满 ~26 核，影响用户其他软件操作。这里
//! 直接用 ort 构建会话（与 fastembed 4.9.1 同版本 ort =2.0.0-rc.9），行为
//! 逐行复刻 fastembed 的分词（padding/truncation/特殊 token）、CLS 池化
//! 与 L2 归一化，仅线程数改为可配置的 `MEMEX_EMBED_THREADS`（默认 2）。
//!
//! 下载脚本（hf-mirror）：
//! ```sh
//! mkdir -p models/bge-small-zh-v1.5/onnx
//! BASE=https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main
//! curl -L -o models/bge-small-zh-v1.5/onnx/model.onnx $BASE/onnx/model.onnx
//! for f in tokenizer.json config.json special_tokens_map.json tokenizer_config.json; do
//!   curl -L -o models/bge-small-zh-v1.5/$f $BASE/$f
//! done
//! ```

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result};
use ndarray::Array2;
use ort::{
    session::{builder::GraphOptimizationLevel, Session},
    value::Value,
};
use tokenizers::{
    AddedToken, PaddingParams, PaddingStrategy, Tokenizer, TruncationParams,
};

/// 模型目录（相对于项目根 / exe CWD）。
// MODEL_DIR is now resolved via config::bge_model_dir() — kept for docs.

/// bge-small-zh-v1.5 输出维度。
pub const DIM: usize = 512;

/// 分词最大长度（与 fastembed DEFAULT_MAX_LENGTH 一致）。
const MAX_LENGTH: usize = 512;

/// ONNX intra-op 线程数：环境变量 `MEMEX_EMBED_THREADS`，默认 2。
/// CPU 压力大就调低，重建慢就调高 — 但别超过物理核数，否则适得其反。
pub fn embed_threads() -> usize {
    std::env::var("MEMEX_EMBED_THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(2)
}

// ---- embedding progress (polled by cmd_embed_progress) ----
pub static EMBED_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
pub static EMBED_TOTAL: AtomicU64 = AtomicU64::new(0);
pub static EMBED_DONE: AtomicU64 = AtomicU64::new(0);

pub struct BgeEmbedder {
    tokenizer: Tokenizer,
    session: Session,
    /// 模型输入是否含 token_type_ids（BERT 系模型需要）。
    need_token_type_ids: bool,
}

fn read_bytes(path: &PathBuf, label: &str) -> Result<Vec<u8>> {
    std::fs::read(path).with_context(|| format!("读取 {label} 失败: {}", path.display()))
}

/// L2 归一化（复刻 fastembed common::normalize）。
fn normalize(v: &mut [f32]) {
    let norm = (v.iter().map(|x| x * x).sum::<f32>()).sqrt();
    let denom = norm + 1e-12;
    for x in v.iter_mut() {
        *x /= denom;
    }
}

impl BgeEmbedder {
    /// 从本地文件初始化 bge-small-zh-v1.5 嵌入模型。
    pub fn new() -> Result<Self> {
        let base = crate::config::bge_model_dir();
        let onnx_path = base.join("onnx").join("model.onnx");
        let tok_path = base.join("tokenizer.json");
        let cfg_path = base.join("config.json");
        let stm_path = base.join("special_tokens_map.json");
        let tc_path = base.join("tokenizer_config.json");

        // Check all files exist
        for (p, label) in [
            (&onnx_path, "ONNX 模型"),
            (&tok_path, "tokenizer.json"),
            (&cfg_path, "config.json"),
            (&stm_path, "special_tokens_map.json"),
            (&tc_path, "tokenizer_config.json"),
        ] {
            if !p.exists() {
                anyhow::bail!(
                    "{label} 不存在: {}\n\
                     请运行下载脚本（见 embed.rs 文档注释）从 hf-mirror 下载模型文件",
                    p.display()
                );
            }
        }

        let onnx_file = read_bytes(&onnx_path, "ONNX 模型")?;

        // ---- 分词器（复刻 fastembed load_tokenizer）----
        let config: serde_json::Value = serde_json::from_slice(&read_bytes(&cfg_path, "config.json")?)
            .context("解析 config.json 失败")?;
        let special_tokens_map: serde_json::Value =
            serde_json::from_slice(&read_bytes(&stm_path, "special_tokens_map.json")?)
                .context("解析 special_tokens_map.json 失败")?;
        let tokenizer_config: serde_json::Value =
            serde_json::from_slice(&read_bytes(&tc_path, "tokenizer_config.json")?)
                .context("解析 tokenizer_config.json 失败")?;

        let mut tokenizer = Tokenizer::from_bytes(read_bytes(&tok_path, "tokenizer.json")?)
            .map_err(|e| anyhow::anyhow!("tokenizer.json 解析失败: {e}"))?;

        // model_max_length 裁剪（bge 为 512，与 MAX_LENGTH 相同，此处防御性保留）
        let model_max_length = tokenizer_config["model_max_length"]
            .as_f64()
            .unwrap_or(f64::MAX) as usize;
        let max_length = MAX_LENGTH.min(model_max_length);
        let pad_id = config["pad_token_id"].as_u64().unwrap_or(0) as u32;
        let pad_token: String = tokenizer_config["pad_token"]
            .as_str()
            .unwrap_or("[PAD]")
            .into();

        let mut tokenizer = tokenizer
            .with_padding(Some(PaddingParams {
                strategy: PaddingStrategy::BatchLongest,
                pad_token,
                pad_id,
                ..Default::default()
            }))
            .with_truncation(Some(TruncationParams {
                max_length,
                ..Default::default()
            }))
            .map_err(|e| anyhow::anyhow!("tokenizer 配置失败: {e}"))?
            .clone();

        let mut tokenizer: Tokenizer = tokenizer.into();

        // 注册 special_tokens_map 中的特殊 token（复刻 fastembed 行为）
        if let serde_json::Value::Object(map) = &special_tokens_map {
            for value in map.values() {
                if value.is_string() {
                    tokenizer.add_special_tokens(&[AddedToken {
                        content: value.as_str().unwrap().into(),
                        special: true,
                        ..Default::default()
                    }]);
                } else if value.is_object() {
                    tokenizer.add_special_tokens(&[AddedToken {
                        content: value["content"].as_str().unwrap_or_default().into(),
                        special: true,
                        single_word: value["single_word"].as_bool().unwrap_or(false),
                        lstrip: value["lstrip"].as_bool().unwrap_or(false),
                        rstrip: value["rstrip"].as_bool().unwrap_or(false),
                        normalized: value["normalized"].as_bool().unwrap_or(false),
                    }]);
                }
            }
        }

        // ---- ONNX 会话（线程数可配置 — 与 fastembed 的唯一行为差异）----
        let threads = embed_threads();
        let session = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(threads)?
            .commit_from_memory(&onnx_file)
            .context("ONNX 模型初始化失败（确认 onnxruntime.dll 在 exe 同目录或 PATH 中）")?;

        let need_token_type_ids = session
            .inputs
            .iter()
            .any(|input| input.name == "token_type_ids");

        eprintln!(
            "embed: ONNX session ready (intra_threads={threads}, token_type_ids={need_token_type_ids})"
        );

        Ok(Self { tokenizer, session, need_token_type_ids })
    }

    /// 批量嵌入文本，返回 512 维 L2 归一化向量列表。
    /// 复刻 fastembed TextEmbedding::embed 的单批路径：
    /// 分词(padding=BatchLongest) → 推理 → CLS 池化(token 0) → L2 归一化。
    pub fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let batch: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
        let encodings = self
            .tokenizer
            .encode_batch(batch, true)
            .map_err(|e| anyhow::anyhow!("分词失败: {e}"))?;

        let batch_size = encodings.len();
        let encoding_length = encodings[0].len();

        let mut ids = Vec::with_capacity(encoding_length * batch_size);
        let mut mask = Vec::with_capacity(encoding_length * batch_size);
        let mut type_ids = Vec::with_capacity(encoding_length * batch_size);
        for enc in &encodings {
            ids.extend(enc.get_ids().iter().map(|x| *x as i64));
            mask.extend(enc.get_attention_mask().iter().map(|x| *x as i64));
            type_ids.extend(enc.get_type_ids().iter().map(|x| *x as i64));
        }

        let ids_array = Array2::from_shape_vec((batch_size, encoding_length), ids)
            .map_err(|e| anyhow::anyhow!("input_ids 形状错误: {e}"))?;
        let mask_array = Array2::from_shape_vec((batch_size, encoding_length), mask)
            .map_err(|e| anyhow::anyhow!("attention_mask 形状错误: {e}"))?;
        let type_ids_array = Array2::from_shape_vec((batch_size, encoding_length), type_ids)
            .map_err(|e| anyhow::anyhow!("token_type_ids 形状错误: {e}"))?;

        let mut session_inputs = ort::inputs![
            "input_ids" => Value::from_array(ids_array)?,
            "attention_mask" => Value::from_array(mask_array.view())?,
        ]?;
        if self.need_token_type_ids {
            session_inputs.push((
                "token_type_ids".into(),
                Value::from_array(type_ids_array)?.into(),
            ));
        }

        let outputs = self
            .session
            .run(session_inputs)
            .map_err(|e| anyhow::anyhow!("bge 嵌入推理失败: {e}"))?;

        // 输出选择复刻 fastembed OUTPUT_TYPE_PRECEDENCE 的 OnlyOne：
        // 单输出模型直接取第一个输出。
        let first_key = outputs
            .keys()
            .next()
            .context("ONNX 模型无输出")?
            .to_string();
        let tensor = outputs
            .get(&first_key)
            .context("ONNX 输出提取失败")?
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow::anyhow!("输出张量提取失败: {e}"))?;

        // CLS 池化：3D (batch, seq, dim) 取 token 0；2D (batch, dim) 原样。
        let mut result: Vec<Vec<f32>> = Vec::with_capacity(batch_size);
        match tensor.ndim() {
            3 => {
                let t = tensor
                    .into_dimensionality::<ndarray::Ix3>()
                    .map_err(|e| anyhow::anyhow!("输出形状错误: {e}"))?;
                for i in 0..batch_size {
                    let mut v = t.slice(ndarray::s![i, 0, ..]).to_vec();
                    normalize(&mut v);
                    result.push(v);
                }
            }
            2 => {
                let t = tensor
                    .into_dimensionality::<ndarray::Ix2>()
                    .map_err(|e| anyhow::anyhow!("输出形状错误: {e}"))?;
                for i in 0..batch_size {
                    let mut v = t.slice(ndarray::s![i, ..]).to_vec();
                    normalize(&mut v);
                    result.push(v);
                }
            }
            n => anyhow::bail!("ONNX 输出维度异常: {n}（预期 2 或 3）"),
        }
        Ok(result)
    }

    /// 嵌入单条文本。
    pub fn embed_single(&self, text: &str) -> Result<Vec<f32>> {
        let result = self.embed_batch(&[text.to_string()])?;
        result
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("embedding returned empty"))
    }
}

/// 进程级共享 embedder：会话构建（91MB 模型 + Level3 图优化）只做一次，
/// 之后所有线程复用。此前 vector.rs 注释声称"model cached after first run"
/// 但实际每次搜索都 `BgeEmbedder::new()` 重建会话，这里真正落实缓存。
static SHARED_EMBEDDER: std::sync::OnceLock<BgeEmbedder> = std::sync::OnceLock::new();

/// 返回进程级共享 embedder（惰性构建，失败不缓存、下次重试）。
pub fn shared_embedder() -> Result<&'static BgeEmbedder> {
    if let Some(e) = SHARED_EMBEDDER.get() {
        return Ok(e);
    }
    let e = BgeEmbedder::new()?;
    Ok(SHARED_EMBEDDER.get_or_init(|| e))
}

/// RAII guard: resets EMBED_IN_PROGRESS when dropped (success or error).
struct EmbedGuard;
impl Drop for EmbedGuard {
    fn drop(&mut self) {
        EMBED_IN_PROGRESS.store(false, Ordering::Relaxed);
    }
}

// ---- incremental-embed sidecar fingerprint ----
// vectors.bin.fp 记录写入时的 chunk 总数 + 若干抽样位置的 (file_id, char_len)。
// 下次增量运行前抽查这些位置：全部吻合才允许按位置复用旧向量，
// 防止 index.bin 被删重建后位置整体偏移而长度检查恰好通过。
fn fingerprint_path(vec_path: &std::path::Path) -> std::path::PathBuf {
    vec_path.with_extension("bin.fp")
}

/// 抽样位置：头、尾、1/4、1/2、3/4 + 前几个（新增尾部最易偏移）。
fn fingerprint_spots(count: u64) -> Vec<usize> {
    let mut spots = vec![0usize, 1, 2];
    if count > 3 {
        spots.push((count / 4) as usize);
        spots.push((count / 2) as usize);
        spots.push((3 * count / 4) as usize);
        spots.push((count - 1) as usize);
    }
    spots.sort_unstable();
    spots.dedup();
    spots
}

/// 读取指纹：(写入时的 chunk 总数, 抽样 (pos, file_id, char_len) 列表)。
fn read_vector_fingerprint() -> Option<(u64, Vec<(usize, i64, u32)>)> {
    let vec_path = crate::vector::vector_path().ok()?;
    read_fingerprint_file(&fingerprint_path(&vec_path))
}

/// 从指定指纹文件读取：(写入时的 chunk 总数, 抽样列表)。
fn read_fingerprint_file(p: &std::path::Path) -> Option<(u64, Vec<(usize, i64, u32)>)> {
    let bytes = std::fs::read(p).ok()?;
    let mut cursor = 0usize;
    let mut rd_u64 = |buf: &[u8]| -> Option<u64> {
        if cursor + 8 > buf.len() {
            return None;
        }
        let v = u64::from_le_bytes(buf[cursor..cursor + 8].try_into().ok()?);
        cursor += 8;
        Some(v)
    };
    let count = rd_u64(&bytes)?;
    let n = rd_u64(&bytes)? as usize;
    let mut spots = Vec::with_capacity(n);
    for _ in 0..n {
        let pos = rd_u64(&bytes)? as usize;
        let file_id = rd_u64(&bytes)? as i64;
        let char_len = rd_u64(&bytes)? as u32;
        spots.push((pos, file_id, char_len));
    }
    if cursor != bytes.len() {
        return None; // trailing garbage — treat as invalid
    }
    Some((count, spots))
}

/// 写入指纹（embed 成功 rename 之后调用）。
fn write_vector_fingerprint(chunks_meta: &[crate::store::ChunkRec]) {
    let Ok(vec_path) = crate::vector::vector_path() else {
        return;
    };
    write_fingerprint_file(&fingerprint_path(&vec_path), chunks_meta);
}

/// 断点续传 tmp 的 sidecar 指纹路径（vectors.bin.tmp.fp）。
fn tmp_fp_path(tmp_path: &std::path::Path) -> std::path::PathBuf {
    tmp_path.with_extension("tmp.fp")
}

fn write_fingerprint_file(p: &std::path::Path, chunks_meta: &[crate::store::ChunkRec]) {
    let count = chunks_meta.len() as u64;
    let mut buf = Vec::with_capacity(8 + fingerprint_spots(count).len() * 24 + 8);
    buf.extend_from_slice(&count.to_le_bytes());
    let spots = fingerprint_spots(count);
    buf.extend_from_slice(&(spots.len() as u64).to_le_bytes());
    for pos in spots {
        let c = &chunks_meta[pos];
        buf.extend_from_slice(&(pos as u64).to_le_bytes());
        buf.extend_from_slice(&(c.file_id as u64).to_le_bytes());
        buf.extend_from_slice(&(c.char_len as u64).to_le_bytes());
    }
    let _ = std::fs::write(p, buf);
}

/// 判断残留 tmp 的指纹能否收养：写入时的 chunk 数 N (=`count`) 只需 <= 当前
/// chunk 数 M —— 位置稳定（add_file 只追加、remove_file 原地标记死、无 compact），
/// 前缀 0..N 的向量在索引增长后仍有效。原先要求 N == M，watcher 每次变动 chunk
/// 数就让几小时的进度归零。索引整体重建导致的位置偏移由抽样指纹拦住。
fn tmp_fingerprint_matches(
    count: u64,
    spots: &[(usize, i64, u32)],
    chunks_meta: &[crate::store::ChunkRec],
) -> bool {
    if count == 0 || count as usize > chunks_meta.len() {
        return false;
    }
    spots.iter().all(|&(pos, file_id, char_len)| {
        pos < count as usize
            && (file_id == 0 || {
                let cur = &chunks_meta[pos];
                cur.file_id == 0 || (cur.file_id == file_id && cur.char_len == char_len)
            })
    })
}

/// Fast-path check (v1.3.1): are all vectors already in sync with the current
/// index? If so the caller can skip creating vectors.bin.tmp and copying the
/// entire file over itself — a pure no-op that used to run on every startup.
///
/// Conditions mirror the incremental-reuse checks in `embed_all_with_idx`:
/// matching chunk count, matching sidecar fingerprint, no leftover tmp.
/// Dead chunks (file_id==0) are NOT a blocker: a successful prior embed already
/// wrote empty markers for them, and search filters dead chunks out anyway
/// (vector.rs:292). Requiring zero dead chunks here made the fast path never
/// fire on any database that had ever run dedup cleanup — i.e. the common case.
fn vectors_fully_up_to_date(chunks_meta: &[crate::store::ChunkRec]) -> bool {
    use std::io::Read;
    let Ok(vec_path) = crate::vector::vector_path() else {
        return false;
    };
    // A leftover tmp means a previous run was interrupted — let the adopt
    // logic handle it rather than bypassing it here.
    if vec_path.with_extension("bin.tmp").exists() {
        return false;
    }
    let Ok(mut old) = std::fs::File::open(&vec_path) else {
        return false;
    };
    let mut hdr = [0u8; 8];
    if old.read_exact(&mut hdr).is_err() {
        return false;
    }
    let count = u64::from_le_bytes(hdr);
    if count != chunks_meta.len() as u64 {
        return false;
    }
    let Some((fp_count, spots)) = read_vector_fingerprint() else {
        return false;
    };
    fp_count == count
        && spots.iter().all(|&(pos, file_id, char_len)| {
            pos < chunks_meta.len()
                && chunks_meta[pos].file_id == file_id
                && chunks_meta[pos].char_len == char_len
        })
}

/// 对所有已索引 chunk 做嵌入，流式写入 vectors.bin。
/// 调用前提：index.bin 中已有 chunk（先跑 `memex index`）。
/// 使用传入的共享索引引用（避免重复加载 976MB index.bin）。
///
/// 优化要点（v1.2）：
/// - 流式读取 chunks.text（按 batch seek+read，不全量加载）
/// - 增量写入临时文件，最后 rename（内存峰值 ≈ 1 batch）
/// - ONNX intra-op 线程可配置（MEMEX_EMBED_THREADS，默认 2），
///   batch=16，每 batch sleep 10ms 让出 CPU
/// - 不在搜索栏暴露按钮，由 indexer 自动后台触发
///
/// 增量构建（v1.2.1）：
/// - vectors.bin 按位置与 BigramIndex.chunks 对齐，且位置稳定
///   （add_file 只追加、remove_file 只标记死，compact 无调用方）
/// - 位置 < 旧长度的非空向量 = 同一文本的同一向量，流式拷贝复用，不跑 ONNX
/// - 只嵌入新增尾部（位置 ≥ 旧长度）；新变死的位置改写为空标记
/// - 关闭软件重开、无变化时秒级完成，不再从头重算
pub fn embed_all_with_idx(idx_arc: &std::sync::Arc<std::sync::RwLock<crate::store::BigramIndex>>) -> Result<()> {
    use crate::vector;
    use std::io::Write;

    // Atomically claim the "in progress" flag FIRST. Callers check the flag
    // before spawning this function, but their check-then-spawn is racy: the
    // file watcher can fire again (every ~2s) while a freshly spawned thread
    // is still cloning chunks_meta below — before the old code set the flag.
    // Two concurrent embeds both File::create the same vectors.bin.tmp and
    // truncate each other's output → corrupted vector file.
    if EMBED_IN_PROGRESS
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        eprintln!("embedding already in progress — skipping duplicate trigger");
        return Ok(());
    }
    // RAII guard: resets the flag on any exit path (error or success).
    let _guard = EmbedGuard;

    // Clone chunk metadata ( lightweight: ~16 bytes per chunk) under a brief
    // read lock, then release.  This avoids holding the read lock for the
    // entire embedding duration, which would block the file watcher's write
    // lock and — because Windows SRW locks are fair — deadlock all searches.
    let (chunks_count, chunks_meta): (usize, Vec<crate::store::ChunkRec>) = {
        let ix = idx_arc.read().unwrap_or_else(|e| e.into_inner());
        (ix.chunks.len(), ix.chunks.clone())
    };

    if chunks_count == 0 {
        anyhow::bail!("no chunks in index — run `memex index` first");
    }

    let total = chunks_count as u64;
    EMBED_TOTAL.store(total, Ordering::Relaxed);
    EMBED_DONE.store(0, Ordering::Relaxed);

    // v1.3.1: nothing changed since the last successful embed — skip the tmp
    // file, the full-file vector copy and the rename entirely. No ONNX load,
    // no disk churn on a no-op startup trigger.
    if vectors_fully_up_to_date(&chunks_meta) {
        EMBED_DONE.store(total, Ordering::Relaxed);
        eprintln!("incremental: all {chunks_count} chunk vectors up to date (skip rewrite)");
        return Ok(());
    }

    // ONNX intra-op 线程数在 BgeEmbedder::new 里配置（MEMEX_EMBED_THREADS，
    // 默认 2）— 此前的 OMP_NUM_THREADS 环境变量从未生效过：Windows 官方
    // onnxruntime.dll 不用 OpenMP 线程池，且显式 intra_threads 配置优先。

    // Stream vectors to a temp file, then rename → vectors.bin
    let vec_path = vector::vector_path()?;
    let tmp_path = vec_path.with_extension("bin.tmp");
    // ---- 断点续传（收养残留 tmp）----
    // tmp 本身就是进度：外层 count 头 + 按位置顺序追加的记录。上次中断
    // 留下的 tmp 若与当前 chunks 对齐（sidecar 指纹校验 count+抽样），
    // 以追加模式收养续写；不对齐则丢弃全量重建。半条记录截断回退到
    // 最后一条完整记录边界。
    let mut file: std::fs::File;
    let mut adopted_done: Option<usize> = None;
    let tmp_adoptable = tmp_path.exists()
        && match read_fingerprint_file(&tmp_fp_path(&tmp_path)) {
            Some((count, spots)) => tmp_fingerprint_matches(count, &spots, &chunks_meta),
            None => false,
        };
    if tmp_adoptable {
        match adopt_tmp(&tmp_path) {
            Some((mut f, done)) => {
                // 索引增长后 tmp 头仍是写入时的旧 count，改写成当前 count，
                // 保证最终 vectors.bin 的头与记录数一致（否则下次读到旧 count）。
                {
                    use std::io::{Seek, SeekFrom, Write};
                    let _ = f.seek(SeekFrom::Start(0));
                    let _ = f.write_all(&(chunks_count as u64).to_le_bytes());
                    let _ = f.seek(SeekFrom::End(0));
                }
                eprintln!(
                    "resuming embedding: adopted leftover tmp ({done}/{} chunks done)",
                    chunks_count
                );
                file = f;
                adopted_done = Some(done);
            }
            None => {
                eprintln!("vectors.bin.tmp unreadable — discarding, full rebuild");
                file = std::fs::File::create(&tmp_path)
                    .with_context(|| format!("无法创建临时向量文件: {}", tmp_path.display()))?;
            }
        }
    } else {
        if tmp_path.exists() {
            eprintln!("vectors.bin.tmp stale (index changed) — discarding, full rebuild");
        }
        file = std::fs::File::create(&tmp_path)
            .with_context(|| format!("无法创建临时向量文件: {}", tmp_path.display()))?;
    }
    if adopted_done.is_none() {
        // 全新 tmp：写 sidecar 指纹，供中断后续传校验
        write_fingerprint_file(&tmp_fp_path(&tmp_path), &chunks_meta);
    }

    // ---- 增量复用（v1.2.1）----
    // vectors.bin 按位置与 BigramIndex.chunks 对齐，且位置稳定：
    // add_file 只追加、remove_file 只原地标记死、compact 无调用方。
    // 因此位置 < old_count 的存活 chunk 的旧向量仍然有效 —— 流式拷贝
    // 复用，不跑 ONNX；只有新增尾部（位置 >= old_count）需要嵌入。
    // chunk 已变死的位置改写为空标记（0 长度）。
    let mut new_start: usize = 0;
    let mut reuse_ok = false;
    // 收养了 tmp 就跳过旧向量复用（tmp 里 0..done 已经写好）
    if adopted_done.is_none() {
    {
        use std::io::Read;
        if let Ok(mut old) = std::fs::File::open(&vec_path) {
            let mut hdr = [0u8; 8];
            let mut old_count: u64 = 0;
            let mut readable =
                old.read_exact(&mut hdr).is_ok() && {
                    old_count = u64::from_le_bytes(hdr);
                    // old file longer than current chunks = index was rebuilt
                    // from scratch — positional reuse is unsafe, full rebuild.
                    old_count <= chunks_count as u64
                };
            if readable && old_count == 0 {
                readable = false;
            }
            // Sidecar fingerprint: guards against an index rebuilt from
            // scratch (deleted index.bin) where positions shifted but the
            // length check above coincidentally passes. Spot-check a few
            // positions' (file_id, char_len) against the current chunks_meta.
            let spots_ok = || -> bool {
                if old_count == 0 {
                    return false;
                }
                let Some(spots) = read_vector_fingerprint() else {
                    return false;
                };
                if spots.0 != old_count {
                    return false;
                }
                spots.1.iter().all(|&(pos, file_id, char_len)| {
                    pos < old_count as usize
                        && (file_id == 0 || {
                            let cur = &chunks_meta[pos];
                            // cur dead (file removed since) is fine — the
                            // copy loop drops that vector anyway. A different
                            // live file_id at the same position means the
                            // index was rebuilt — positions shifted.
                            cur.file_id == 0
                                || (cur.file_id == file_id && cur.char_len == char_len)
                        })
                })
            };
            if readable && !spots_ok() {
                eprintln!("vectors fingerprint mismatch — full rebuild");
                readable = false;
            }
            if readable {
                let old_count = old_count as usize;
                // bincode format: u64(outer_len) + per vec: u64(inner_len) + data
                file.write_all(&(chunks_count as u64).to_le_bytes())?;
                let mut pos = 0usize;
                let mut reused = 0usize;
                let mut read_err = false;
                let mut buf = vec![0u8; 64 * 1024];
                'copy: while pos < old_count {
                    let mut len_hdr = [0u8; 8];
                    if old.read_exact(&mut len_hdr).is_err() {
                        read_err = true;
                        break 'copy;
                    }
                    let vlen = u64::from_le_bytes(len_hdr) as usize;
                    let dead_now = chunks_meta[pos].file_id == 0;
                    if vlen == 0 {
                        // was empty (dead) — stays an empty marker
                        file.write_all(&0u64.to_le_bytes())?;
                    } else if dead_now {
                        // live → dead: drop the old vector, skip its data
                        let mut skip = vlen * 4;
                        while skip > 0 {
                            let n = std::cmp::min(skip, buf.len());
                            if old.read_exact(&mut buf[..n]).is_err() {
                                read_err = true;
                                break 'copy;
                            }
                            skip -= n;
                        }
                        file.write_all(&0u64.to_le_bytes())?;
                    } else {
                        // still live with a valid old vector — copy through
                        file.write_all(&len_hdr)?;
                        let mut remaining = vlen * 4;
                        while remaining > 0 {
                            let n = std::cmp::min(remaining, buf.len());
                            if old.read_exact(&mut buf[..n]).is_err() {
                                read_err = true;
                                break 'copy;
                            }
                            file.write_all(&buf[..n])?;
                            remaining -= n;
                        }
                        reused += 1;
                    }
                    pos += 1;
                    if pos % 65536 == 0 {
                        EMBED_DONE.store(pos as u64, Ordering::Relaxed);
                    }
                }
                if read_err {
                    // Old file truncated/corrupt mid-way — full rebuild.
                    eprintln!("old vectors.bin unreadable mid-way — full rebuild");
                    file.set_len(0)?;
                    use std::io::Seek;
                    file.seek(std::io::SeekFrom::Start(0))?;
                } else {
                    new_start = old_count;
                    reuse_ok = true;
                    EMBED_DONE.store(new_start as u64, Ordering::Relaxed);
                    eprintln!(
                        "incremental: reused {reused} existing vectors, embedding {} new chunks",
                        chunks_count - new_start
                    );
                }
            }
        }
    }
    if !reuse_ok {
        // First run (or old file unusable): plain full-embed header.
        file.write_all(&(chunks_count as u64).to_le_bytes())?;
    }
    }

    // 续写起点：收养 tmp 的进度，或增量复用起点
    let embed_from = adopted_done.unwrap_or(new_start);
    EMBED_DONE.store(embed_from as u64, Ordering::Relaxed);
    if embed_from >= chunks_count {
        // Nothing new to embed — flush and rename. Instant on unchanged index.
        file.flush()?;
        drop(file);
        std::fs::rename(&tmp_path, &vec_path)
            .with_context(|| format!("rename {:?} → {:?}", tmp_path, vec_path))?;
        write_vector_fingerprint(&chunks_meta);
        let _ = std::fs::remove_file(tmp_fp_path(&tmp_path));
        eprintln!("incremental: all {chunks_count} chunk vectors up to date");
        return Ok(());
    }

    eprintln!("loading bge-small-zh-v1.5 model (from local models/ dir)…");
    let embedder = BgeEmbedder::new()?;
    eprintln!(
        "model loaded. embedding {} new chunks (positions {new_start}..{chunks_count}, batch=16)…",
        chunks_count - new_start
    );

    const BATCH: usize = 16;
    let mut done = embed_from;
    for start in (embed_from..chunks_count).step_by(BATCH) {
        let end = std::cmp::min(start + BATCH, chunks_count);

        // Acquire read lock ONLY for reading texts, then release immediately.
        // The lock is held for microseconds (file seek + read), not for the
        // expensive ONNX inference that follows.
        let all_texts = {
            let ix = idx_arc.read().unwrap_or_else(|e| e.into_inner());
            ix.read_texts_batch(start, end)
        };

        let batch: Vec<String> = (0..all_texts.len())
            .map(|i| {
                let text = &all_texts[i];
                let cm = &chunks_meta[start + i];
                // 信息密度漏斗：非向量层文件的 chunk 一律嵌入占位空白（模型需要
                // 非空输入），落盘时写空向量标记 — top_k 自然跳过，不进语义搜索。
                if cm.file_id == 0 || text.trim().is_empty() || !cm.vector_ok {
                    String::from(" ")
                } else {
                    text.clone()
                }
            })
            .collect();

        let embeddings = embedder.embed_batch(&batch)?;

        for (i, emb) in embeddings.into_iter().enumerate() {
            let chunk = &chunks_meta[start + i];
            if chunk.file_id == 0 || !chunk.vector_ok {
                // Dead or non-vector-tier chunk: write empty vector (bincode: u64(0))
                file.write_all(&0u64.to_le_bytes())?;
            } else {
                // Write inner length + f32 data (bincode-compatible)
                file.write_all(&(emb.len() as u64).to_le_bytes())?;
                let bytes: &[u8] = unsafe {
                    std::slice::from_raw_parts(emb.as_ptr() as *const u8, emb.len() * 4)
                };
                file.write_all(bytes)?;
            }
        }

        done = end;
        EMBED_DONE.store(done as u64, Ordering::Relaxed);
        eprint!("
  {done}/{} chunks", chunks_count);

        // Yield CPU between batches to avoid hogging
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    eprintln!();

    file.flush()?;
    drop(file);

    // Atomic rename → vectors.bin
    std::fs::rename(&tmp_path, &vec_path)
        .with_context(|| format!("rename {:?} → {:?}", tmp_path, vec_path))?;

    write_vector_fingerprint(&chunks_meta);
    let _ = std::fs::remove_file(tmp_fp_path(&tmp_path));

    eprintln!("embedded {} chunks → vectors.bin (streaming write)", done);
    Ok(())
}

/// 尽量填满 buf；返回实际读到的字节数（Ok(0) = 干净 EOF）。
fn read_full(f: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0usize;
    while got < buf.len() {
        match f.read(&mut buf[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(got)
}

/// 断点续传：扫描 tmp 统计完整记录数，返回 (读+写句柄, 已完成记录数)。
/// 半条记录（崩溃截断）回退到最后一条完整记录边界（set_len 截断）。
/// 调用方负责先做 sidecar 指纹校验（索引未变才可收养）。
fn adopt_tmp(tmp_path: &std::path::Path) -> Option<(std::fs::File, usize)> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::options()
        .read(true)
        .write(true)
        .open(tmp_path)
        .ok()?;
    let mut hdr = [0u8; 8];
    if read_full(&mut f, &mut hdr).ok()? != 8 {
        return None; // 连外层 count 头都不完整 — 无法收养
    }
    let mut done = 0usize;
    let mut off: u64 = 8;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match read_full(&mut f, &mut hdr) {
            Ok(8) => {}
            Ok(0) => break, // 记录边界上的干净 EOF
            _ => {
                // 半条记录头 — 截断回最后完整边界
                let _ = f.set_len(off);
                let _ = f.seek(SeekFrom::Start(off));
                break;
            }
        }
        let vlen = u64::from_le_bytes(hdr) as usize;
        let mut remaining = vlen * 4;
        let mut ok = true;
        while remaining > 0 {
            let n = std::cmp::min(remaining, buf.len());
            match read_full(&mut f, &mut buf[..n]) {
                Ok(m) if m == n => remaining -= m,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            let _ = f.set_len(off);
            let _ = f.seek(SeekFrom::Start(off));
            break;
        }
        off += 8 + (vlen as u64) * 4;
        done += 1;
    }
    if f.seek(SeekFrom::End(0)).is_err() {
        return None;
    }
    Some((f, done))
}

/// CLI 兼容：从磁盘加载索引后调用 embed_all_with_idx。
pub fn embed_all() -> Result<()> {
    use std::sync::{Arc, RwLock};
    let idx = Arc::new(RwLock::new(crate::store::BigramIndex::load()?));
    embed_all_with_idx(&idx)
}

#[cfg(test)]
mod tests {
    use super::tmp_fingerprint_matches;
    use crate::store::ChunkRec;

    fn chunk(file_id: i64, char_len: u32) -> ChunkRec {
        ChunkRec { file_id, seq: 0, char_len, vector_ok: true }
    }

    #[test]
    fn adopt_tmp_when_index_grew_after_partial_run() {
        // tmp 写到 100 个 chunk 时中断，索引随后追加到 150：前缀仍有效 → 收养。
        let meta: Vec<ChunkRec> = (0..150).map(|i| chunk(i + 1, 10)).collect();
        let spots = vec![(0usize, 1i64, 10u32), (50, 51, 10), (99, 100, 10)];
        assert!(tmp_fingerprint_matches(100, &spots, &meta));
    }

    #[test]
    fn reject_tmp_when_index_rebuilt_positions_shifted() {
        let meta: Vec<ChunkRec> = (0..150).map(|i| chunk(i + 1000, 10)).collect();
        // 同样的 count，但抽样位置的 file_id 全变了 → 索引被重建 → 拒绝。
        let spots = vec![(0usize, 1i64, 10u32), (50, 51, 10)];
        assert!(!tmp_fingerprint_matches(100, &spots, &meta));
    }

    #[test]
    fn reject_tmp_count_exceeding_current_index() {
        let meta: Vec<ChunkRec> = (0..80).map(|i| chunk(i + 1, 10)).collect();
        // 索引缩小（如全量重建后文件减少）：tmp 的 count 比当前还大 → 拒绝。
        let spots = vec![(0usize, 1i64, 10u32)];
        assert!(!tmp_fingerprint_matches(100, &spots, &meta));
    }

    #[test]
    fn tolerate_newly_dead_chunks_in_prefix() {
        // watcher 删除文件把前缀某 chunk 标记死（file_id=0）：收养仍安全。
        let mut meta: Vec<ChunkRec> = (0..150).map(|i| chunk(i + 1, 10)).collect();
        meta[50].file_id = 0;
        meta[50].char_len = 0;
        let spots = vec![(0usize, 1i64, 10u32), (50, 51, 10)];
        assert!(tmp_fingerprint_matches(100, &spots, &meta));
    }
}
