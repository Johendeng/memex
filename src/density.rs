//! 信息密度自动筛选 — 三层漏斗（L0/L1），零配置。
//!
//! 用户只加文件夹，其余全自动。判断一个文件值不值得进知识库：
//! - L0 硬排除：目录黑名单、锁文件/压缩产物、尺寸异常（零成本，纯路径）
//! - L1 元数据密度评分：扩展名先验 + 路径语义 + 深度 + 尺寸（不读内容）
//!
//! L2（内容采样评分）暂不实现 — L0+L1 在模拟中已能将 45 万文件
//! 淘汰到 ~13 万进 bigram / ~4 万进向量层（实测 meta.json 分布）。
//!
//! 分数语义：
//! - 0-24  ：不进任何索引（噪音）
//! - 25-64 ：进 bigram 全文索引（宽进，保持搜索覆盖面）
//! - 65-100：进向量层（语义搜索 + 相似文档只跑高质量语料）
//!
//! score 存入 FileRec.value_score（meta.json），`memex why <path>` 可解释。


/// 进 bigram 全文索引的及格线。
pub const BIGRAM_PASS: i32 = 25;
/// 进向量层（语义搜索/相似文档）的分数线。
pub const VECTOR_PASS: i32 = 65;

/// L0 目录黑名单（路径任一段命中即整体排除，大小写不敏感）。
const L0_DIRS: &[&str] = &[
    "node_modules", "bower_components", ".git", ".svn", ".hg",
    "dist", "build", "target", "vendor", "__pycache__",
    ".cache", "coverage", "out", ".idea", ".vs", ".gradle",
];

/// L0 文件名黑名单（锁文件：机器生成，零检索价值）。
const L0_NAMES: &[&str] = &[
    "package-lock.json", "yarn.lock", "pnpm-lock.yaml", "composer.lock",
    "gemfile.lock", "cargo.lock", "poetry.lock", "pipfile.lock",
    "poetry.lock", "pdm.lock", "uv.lock",
];

/// L0：小于此字节数的文本文件淘汰（配置碎片/缓存标记）。
const L0_MIN_BYTES: u64 = 1024;

/// 扩展名先验分 — 该类型文件"是知识"的先验概率。
fn ext_prior(ext: &str) -> Option<i32> {
    Some(match ext {
        "md" | "markdown" | "docx" => 85,
        "pdf" => 80,
        "xlsx" | "pptx" => 75,
        "rst" | "org" => 70,
        "txt" => 60,
        "csv" => 55,
        "htm" | "html" => 45,
        "json" => 25,
        "png" | "jpg" | "jpeg" | "bmp" | "tiff" | "tif" | "webp" => 15,
        _ => return None, // 未识别类型：交给 FilterRules.include_exts 决定去留
    })
}

/// 路径语义加分目录（中文/英文常见知识目录名，大小写不敏感）。
const GOOD_DIRS: &[&str] = &[
    "docs", "doc", "文档", "资料", "notes", "note", "笔记", "方案", "report",
    "报告", "设计", "design", "manual", "手册", "guide", "规范", "spec",
    "白皮书", "paper", "论文",
];

/// 路径语义减分目录（资源/缓存/测试/模板类）。
const BAD_DIRS: &[&str] = &[
    "assets", "img", "images", "image", "pic", "pics", "static", "cache",
    "缓存", "test", "tests", "示例", "example", "examples", "demo", "samples",
    "sample", "temp", "tmp", "模板", "template", "templates", "skins",
    "icons", "icon", "fonts",
];

/// L1 评分（0-100）。`path_segments` = 相对路径按 '/' 切分（最后一段是文件名）。
///
/// 信号：扩展名先验 + 路径语义（每个命中 ±18）+ 目录深度惩罚 + 小文件惩罚。
/// 未识别扩展名给中性 30 分（能被 include_exts 放进来但先验不高）。
pub fn score(path_segments: &[&str], ext: &str, size: u64) -> i32 {
    let mut s = ext_prior(ext).unwrap_or(30);

    let dirs: Vec<&str> = if path_segments.is_empty() {
        Vec::new()
    } else {
        path_segments[..path_segments.len() - 1].to_vec()
    };
    for d in &dirs {
        let dl = d.to_lowercase();
        if GOOD_DIRS.iter().any(|g| g.eq_ignore_ascii_case(&dl) || *g == dl) {
            s += 18;
        } else if BAD_DIRS.iter().any(|b| b.eq_ignore_ascii_case(&dl) || *b == dl) {
            s -= 18;
        }
    }

    // 目录过深：层层套娃的目录更可能是程序产物而非用户知识
    let depth = path_segments.len();
    if depth >= 8 {
        s -= (depth as i32 - 7) * 4;
    }

    // 过小文件惩罚（<2KB 的"文档"多半是配置/模板）
    if size < 2 * 1024 {
        s -= 15;
    }

    s.clamp(0, 100)
}

/// L1 同名聚集惩罚：一个目录里文件越多越可能是站点镜像/资源包。
/// 返回惩罚分（200+ 文件的目录 -25）。
pub fn dir_cluster_penalty(file_count_in_dir: usize) -> i32 {
    if file_count_in_dir >= 200 { -25 } else { 0 }
}

/// L0 硬排除 + L1 评分的合并入口。
///
/// 返回 `None` = L0 排除（不进任何索引）；
/// 返回 `Some(score)` = 该文件的 value score（调用方再按 BIGRAM_PASS 分流）。
///
/// `path_segments`: 相对路径按 '/' 切分；`name`: 文件名（小写比较）。
pub fn evaluate(path_segments: &[&str], name: &str, ext: &str, size: u64) -> Option<i32> {
    // ---- L0 ----
    let dirs: Vec<&str> = if path_segments.is_empty() {
        Vec::new()
    } else {
        path_segments[..path_segments.len() - 1].to_vec()
    };
    for d in &dirs {
        if L0_DIRS.iter().any(|x| x.eq_ignore_ascii_case(d)) {
            return None;
        }
    }
    let name_lower = name.to_lowercase();
    if L0_NAMES.iter().any(|n| *n == name_lower) {
        return None;
    }
    if size < L0_MIN_BYTES {
        return None;
    }

    // ---- L1 ----
    Some(score(path_segments, ext, size))
}

/// 便捷封装：从绝对路径取 segments 复杂（含盘符），调用方统一传 rel_path 切分。
/// rel 形如 "docs/设计/x.md"；返回 None=L0 排除。
pub fn evaluate_rel(rel_segments: &[&str], ext: &str, size: u64) -> Option<i32> {
    let name = rel_segments.last().copied().unwrap_or("");
    evaluate(rel_segments, name, ext, size)
}

/// 判断一个文件是否应进向量层。
pub fn vector_eligible(value_score: i32) -> bool {
    value_score >= VECTOR_PASS
}

/// 判断一个文件是否应进 bigram 全文索引。
pub fn bigram_eligible(value_score: i32) -> bool {
    value_score >= BIGRAM_PASS
}

/// `memex why <path>` — 可解释输出：L0/L1 各层得分与结论。
pub fn explain(rel: &str, ext: &str, size: u64, cluster_count: usize) -> String {
    let segments: Vec<&str> = rel.split('/').collect();
    let name = segments.last().copied().unwrap_or("");
    let mut lines = Vec::new();

    // L0 逐条解释
    let dirs: Vec<&str> = if segments.is_empty() {
        Vec::new()
    } else {
        segments[..segments.len() - 1].to_vec()
    };
    let mut l0_hit: Option<&str> = None;
    for d in &dirs {
        if let Some(x) = L0_DIRS.iter().find(|x| x.eq_ignore_ascii_case(d)) {
            l0_hit = Some(x);
            break;
        }
    }
    if let Some(x) = l0_hit {
        lines.push(format!("L0: 目录黑名单命中 `{x}` → 排除"));
        return lines.join("\n");
    }
    if L0_NAMES.iter().any(|n| *n == name.to_lowercase()) {
        lines.push("L0: 锁文件（机器生成）→ 排除".to_string());
        return lines.join("\n");
    }
    if size < L0_MIN_BYTES {
        lines.push(format!("L0: {size}B < {L0_MIN_BYTES}B（过小）→ 排除"));
        return lines.join("\n");
    }
    lines.push("L0: 通过".to_string());

    // L1 分项
    let mut s = ext_prior(ext).unwrap_or(30);
    lines.push(format!("L1: 扩展名先验 ({ext}) = {s}"));
    let mut dir_note = String::new();
    for d in &dirs {
        let dl = d.to_lowercase();
        if GOOD_DIRS.iter().any(|g| g.eq_ignore_ascii_case(&dl) || *g == dl) {
            s += 18;
            dir_note.push_str(&format!(" +18[{d}]"));
        } else if BAD_DIRS.iter().any(|b| b.eq_ignore_ascii_case(&dl) || *b == dl) {
            s -= 18;
            dir_note.push_str(&format!(" -18[{d}]"));
        }
    }
    if !dir_note.is_empty() {
        lines.push(format!("L1: 路径语义:{dir_note}"));
    }
    let depth = segments.len();
    if depth >= 8 {
        let p = (depth as i32 - 7) * 4;
        s -= p;
        lines.push(format!("L1: 深度惩罚 depth={depth} → -{p}"));
    }
    if size < 2 * 1024 {
        s -= 15;
        lines.push("L1: 小文件惩罚 (<2KB) → -15".to_string());
    }
    if cluster_count >= 200 {
        s -= 25;
        lines.push(format!("L1: 同目录聚集 ({cluster_count} 文件) → -25"));
    }
    let s = s.clamp(0, 100);
    lines.push(format!("总分: {s}"));

    if !bigram_eligible(s) {
        lines.push("结论: 不进索引（噪音）".to_string());
    } else if !vector_eligible(s) {
        lines.push(format!(
            "结论: 进全文索引（及格线 {}），不进向量层（向量线 {}）",
            BIGRAM_PASS,
            VECTOR_PASS
        ));
    } else {
        lines.push(format!("结论: 进全文索引 + 向量层（向量线 {}）", VECTOR_PASS));
    }
    lines.join("\n")
}
