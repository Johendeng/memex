# v1.3.1 — 重复文件清理安全加固 / Safe Duplicate Cleanup

> 重复文件扫描三层安全过滤（杜绝误删软件文件）+ 删除前郑重确认（type-to-confirm）——本版本主打「清理只碰你的文档，且删前必经人工确认」。

---

## 中文

### 🧹 重复文件清理三层安全过滤（本轮主打）

1.3.0 的重复扫描曾把软件自带的文档（conda/CMake Help/JDK legal 等）当成重复候选，删除后可能影响程序运行。本版用三层规则严格收窄候选：

- **前缀黑名单**：路径分段以已知危险片段开头即排除（`miniconda3`、`node_modules`、`venv`、`target` 等）。修复了 1.3.1 早期整段匹配挡不住 `miniconda3` 的漏网
- **软件目录探测**：扫描时逐级探测祖先目录（跳过盘符根），目录内 ≥2 个二进制文件（exe/dll…）或含标记子目录（bin/lib/include…）即判定为软件目录，其下所有文件不进候选——对未知软件目录同样有效，零配置
- **自身目录兜底**：版本号目录（如 `cmake-3.17`、`5.0.13.8035`）且本身是软件目录，或程序资源目录（同目录 ≥2 个模型/数据文件，如 OCR 模型目录），均排除

中文目录名永不触发版本号匹配；单个 exe 不会连累整个 Downloads 目录的文档；探测结果按目录缓存，扫描性能不受影响。旧扫描缓存因格式版本升级自动作废，首次扫描会全量重扫一次。

### ⚠️ 删除前郑重确认（type-to-confirm）

- 确认框明确写出**将删除的文件数**（而非组数）、"**不进入回收站，无法通过任何方式找回**"
- 删除按钮在手动输入「**删除**」二字前保持禁用，红色危险样式，输入框自动聚焦
- Esc 随时可取消；其他对话框（删记忆/删笔记等）行为不变

### 🔧 其他改进（自 1.3.0）

- 去重扫描不再随启动自动触发，结果缓存落盘跨启动复用，重启后秒出结果
- 向量生成/重索引并发时去重缓存不再被反复失效（指纹改多重集哈希）
- 向量重算加密度闸门：仅向量层文件变动才触发，CPU 占用大幅下降
- 索引更新期间保留旧扫描结果并显示「结果可能过期」徽标

### 📦 安装包

| 平台 | 文件 | 说明 |
|------|------|------|
| Windows | `Memex-Setup-1.3.1.exe` | Inno Setup 安装程序，x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | .app bundle，arm64 + x86_64 |
| Linux | `Memex-x86_64.AppImage` | AppImage，x86_64 |

### 📝 许可

Apache-2.0 · Copyright 2026 JohenDeng

---

## English

### 🧹 Three-Tier Safety Filter for Duplicate Cleanup (Highlight)

The 1.3.0 duplicate scan treated software-bundled documents (conda libs, CMake Help, JDK legal files) as cleanup candidates — deleting them could break programs. This release narrows candidates with three tiers:

- **Prefix blacklist**: any path segment starting with a known risky prefix (`miniconda3`, `node_modules`, `venv`, `target`, …) is excluded — fixing the exact-match miss on `miniconda3`
- **Software directory detection**: ancestor directories are probed at scan time (drive root skipped); a dir with ≥2 binaries (exe/dll…) or marker subdirs (bin/lib/include…) is a software tree and all files under it are excluded — works for unknown software too, zero config
- **Own-directory fallback**: version-named dirs (`cmake-3.17`, `5.0.13.8035`) that are also software dirs, and program-resource dirs (≥2 model/data files alongside, e.g. an OCR model dir), are excluded

Non-ASCII directory names never match version patterns; a single exe does not condemn a whole Downloads folder; probe results are cached per directory so scan speed is unaffected. Old scan caches are auto-invalidated by the format-version bump; the first scan after upgrade re-hashes once.

### ⚠️ Type-to-Confirm Before Deletion

- The dialog states the **number of files** to delete (not groups) and that files are "**removed from disk directly — no recycle bin, no way to recover**"
- The delete button stays disabled until you type "**删除**"; red danger styling, input auto-focused
- Esc cancels anytime; other dialogs (memory/note deletion) unchanged

### 🔧 Other Improvements (since 1.3.0)

- Dedup scan no longer auto-triggers on startup; the result cache persists across restarts
- The scan cache no longer thrashes during embedding/reindex (multiset-hash fingerprint)
- Vector recomputation gated by density layer changes — much lower CPU
- Stale results keep showing with an "index updating" badge during reindex

### 📦 Downloads

| Platform | File | Notes |
|----------|------|-------|
| Windows | `Memex-Setup-1.3.1.exe` | Inno Setup installer, x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | .app bundle, arm64 + x86_64 |
| Linux | `Memex-x86_64.AppImage` | AppImage, x86_64 |

### 📝 License

Apache-2.0 · Copyright 2026 JohenDeng

---

# v1.3.0 — 信息密度漏斗 / Information-Density Funnel

> 零配置三层文件选择、向量重建 CPU 大幅下降、重复文件清理全面可用、索引格式 v4——本版本主打「装完即用，不打扰你的电脑」。

---

## 中文

### 🫧 信息密度漏斗（本轮主打）

- **三层文件选择，零配置默认启用**：L0 硬排除（目录/文件名/体积）→ L1 打分（扩展名先验、路径语义、深度惩罚）→ 关键词索引门槛 ≥25 分、语义向量门槛 ≥65 分
- 垃圾文件（缓存、构建产物、依赖包、二进制大文件）自动不进索引，首次全盘扫描快得多
- 新增 `memex why <path>` CLI 与 HTTP `cmd_why` / `cmd_filtered_list`：随时查一个文件为什么被收/被滤
- 设置页新增只读密度卡片，直观展示漏斗过滤效果

### ⚡ 向量重建 CPU 修复

- 绕过 fastembed 直用 onnxruntime，线程数可配置（`MEMEX_EMBED_THREADS`，默认 2）
- 32 核机器上 CPU 峰值从 ~26 核降到 ~2 核（2761% → 205%），重建期间不再卡其他软件
- 向量输出与修复前逐字节一致，**存量 vectors.bin 无需重建**，语义搜索结果不变
- 每次搜索重建 91MB ONNX 会话的问题一并修复（进程级缓存），搜索更快

### 🧹 重复文件清理（全面可用）

- 后台扫描改为 start-and-poll 模式（单后台线程 + 结果缓存），扫描期间界面不卡
- 向量生成/重索引并发时缓存不再被反复失效：指纹改为多重集哈希，只有文件集合真正变化才失效
- 索引更新期间保留旧结果并显示「⚠ 索引更新中 · 结果可能过期」徽标；清理完重扫正确显示「未发现重复文件」
- 清理确认/提示改用应用内对话框——修复桌面壳（wry/WebView2）下原生 confirm 静默失效导致「点清理没反应」的问题，删记忆/删笔记等全部确认框同步修复
- 删除失败的错误提示补充中文常见原因（无删除权限如 conda pkgs / 系统目录、文件被占用），可放心忽略的失败一目了然

### 📦 索引格式 v4

- `ChunkRec.vector_ok` 字段落地：被密度漏斗滤掉的文件不做向量，索引更小
- v3 索引自动兼容读取，重扫后升级，无需手动迁移
- postings 增量超 200 万条自动合并回主索引，长期增量不膨胀
- 统计页向量计数改为只读 8 字节头（不再全量加载 3GB 向量文件）

### 🐛 其他修复

- 启动模式选择页 footer 版本号改为编译期注入（不再随发版漏改）
- dedup 扫描中百分比显示 `[object Object]%` 的渲染错误

### 📦 安装包

| 平台 | 文件 | 说明 |
|------|------|------|
| Windows | `Memex-Setup-1.3.0.exe` | Inno Setup 安装程序，x86_64 |

### 📝 许可

Apache-2.0 · Copyright 2026 JohenDeng

---

## English

### 🫧 Information-Density Funnel (Highlight of This Release)

- **Three-tier file selection, zero-config by default**: L0 hard exclusion (dir/name/size) → L1 scoring (extension prior, path semantics, depth penalty) → thresholds of ≥25 for keyword indexing and ≥65 for semantic vectors
- Junk files (caches, build artifacts, dependency folders, large binaries) stay out of the index automatically — first full-disk scans are much faster
- New `memex why <path>` CLI plus HTTP `cmd_why` / `cmd_filtered_list`: find out exactly why any file was indexed or filtered
- Read-only density card on the Settings page shows the funnel's effect at a glance

### ⚡ Vector Rebuild CPU Fix

- Bypasses fastembed and uses onnxruntime directly, with a configurable thread count (`MEMEX_EMBED_THREADS`, default 2)
- CPU peak on a 32-core machine drops from ~26 cores to ~2 (2761% → 205%) — no more freezing other apps during rebuilds
- Vector output is byte-identical to before: **existing vectors.bin needs no rebuild**, semantic search results unchanged
- Also fixes the per-search reconstruction of the 91MB ONNX session (now cached at process level) — faster searches

### 🧹 Duplicate File Cleanup (Fully Usable)

- Background scanning is now start-and-poll (single background thread + result cache) — no more UI freezes during scans
- Scan cache no longer invalidated repeatedly during concurrent embedding/reindexing: the fingerprint is now a multiset hash that only changes when the actual file set changes
- While the index is updating, previous results are kept with a "⚠ Index updating · results may be stale" badge; after cleaning everything, a rescan correctly shows "No duplicates found"
- Confirmation dialogs moved in-app — fixes silent native `confirm()` failures in the desktop shell (wry/WebView2) that made the cleanup button appear dead; delete-memory/delete-note confirmations fixed as well
- Deletion failures now show common causes in Chinese (no delete permission e.g. conda pkgs / system dirs, file in use) so ignorable failures are obvious

### 📦 Index Format v4

- New `ChunkRec.vector_ok` field: files filtered by the density funnel skip vector generation — smaller index
- v3 indexes load transparently and upgrade on rescan; no manual migration
- Delta postings auto-merge back into the main index past 2M entries — no long-term bloat
- Stats page vector count now reads an 8-byte header instead of loading the full 3GB vector file

### 🐛 Other Fixes

- Startup mode page footer version is now injected at compile time (no more missed bumps)
- Fixed `[object Object]%` rendering in the dedup scan progress

### 📦 Installers

| Platform | File | Notes |
|----------|------|-------|
| Windows | `Memex-Setup-1.3.0.exe` | Inno Setup installer, x86_64 |

### 📝 License

Apache-2.0 · Copyright 2026 JohenDeng

---

# v1.2.1 — 智能体记忆体升级 / Agent Memory Power-Up

> Agent 标签管理、记忆打标、预览弹窗 Tab 化、文件编码自动识别——AI 记忆体能力全面进化。

---

## 中文

### 🧠 智能体记忆体（本轮主打）

#### Agent 标签编辑/删除
- 新增 `memex_untag` MCP 工具：三档删除（单值 / 按维度 / 全删）
- 新增 `memex_edit_tag` MCP 工具：全库批量改标签值，自动去重合并

#### Agent 记忆打标
- `memex_remember` 支持 `tags` 归类参数（如 `["memex","开发"]`），更新时自动合并去重
- `memex_recall` 支持按 `tag` 过滤（大小写不敏感子串匹配）
- 记忆页新增标签 chip 筛选，编辑器支持逗号分隔输入标签

### ✨ 新特性

#### 预览弹窗 Tab 化
- 👁 预览 / ✏️ 编辑 / 🔗 相似文档 三 Tab 同级切换，操作层级统一
- 相似文档列表撑满弹窗主体：文件名 + 目录 + 相似度 + 内容摘要
- 相似结果跨 Tab 切换保留，不重复请求

#### 相似文件完整操作
- 单击预览跳转、双击系统默认程序打开
- 行内 hover 快捷按钮（预览 / 打开文件）
- 右键菜单：预览、打开文件、打开所在文件夹、复制文件路径 / 文件名 / 文件夹路径

#### 文件编码自动识别
- UTF-8 / UTF-8 BOM / UTF-16 / GBK 自动检测，GBK 等编码文件不再乱码
- 保存按原编码回写——不会偷偷把 GBK 文件转成 UTF-8，BOM 保留
- 编辑器状态栏显示当前文件编码

#### 分类页文件操作
- 维度分类中文件行支持预览、查找相似文档、右键菜单，与搜索结果一致

### 📦 安装包

| 平台 | 文件 | 说明 |
|------|------|------|
| Windows | `Memex-Setup-1.2.1.exe` | Inno Setup 安装程序，x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | 免安装，一个文件通吃所有发行版 |

### 📝 许可

Apache-2.0 · Copyright 2026 JohenDeng

---

## English

### 🧠 Agent Memory (Highlight of This Release)

#### Agent Tag Editing & Deletion
- New `memex_untag` MCP tool: three-level deletion (single value / by dimension / all)
- New `memex_edit_tag` MCP tool: bulk rename tag values across the library with auto-dedup

#### Agent Memory Tagging
- `memex_remember` now accepts `tags` for categorization (e.g. `["memex","dev"]`); updates merge and dedupe automatically
- `memex_recall` supports filtering by `tag` (case-insensitive substring match)
- Memories page gains tag-chip filtering and comma-separated tag input in the editor

### ✨ New Features

#### Preview Modal with Tabs
- 👁 Preview / ✏️ Edit / 🔗 Similar docs — three tabs at the same level, unified interaction
- Similar docs list fills the modal body: filename + directory + similarity + snippet
- Similar results persist across tab switches, no duplicate requests

#### Full File Operations on Similar Docs
- Click to preview, double-click to open with the system default app
- Inline hover quick actions (preview / open file)
- Context menu: preview, open file, open containing folder, copy file path / filename / folder path

#### Automatic Text Encoding Detection
- Auto-detects UTF-8 / UTF-8 BOM / UTF-16 / GBK — no more garbled text
- Saves back in the original encoding — GBK files are never silently converted to UTF-8, BOMs preserved
- Editor status bar shows the current encoding

#### File Operations on the Classification Page
- File rows in tag dimensions now support preview, find-similar, and context menus, matching search results

### 📦 Installers

| Platform | File | Notes |
|----------|------|-------|
| Windows | `Memex-Setup-1.2.1.exe` | Inno Setup installer, x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | No installation needed, single file for all distros |

### 📝 License

Apache-2.0 · Copyright 2026 JohenDeng

---

# v1.2.0 — 稳定性与性能优化 / Stability & Performance

> 修复「查找相似」卡死、搜索被索引阻塞、向量生成 CPU 占用过高等关键问题。

---

## 中文

### 🐛 Bug 修复

#### 「查找相似」点击后搜索卡死（关键）
- **三阶段锁拆分**：Phase 1 短暂锁获取文件分片列表 → Phase 2 完全无锁计算向量余弦相似度 → Phase 3 短暂锁解析元数据，彻底消除对搜索请求的阻塞
- **空向量 panic 修复**：当 `vectors[0]` 为空向量（dim=0）时 centroid 计算越界 panic 导致线程死亡，改用 `iter().find(|v| !v.is_empty())` 安全获取维度
- **前端 loading 状态**：点击后添加 `similarLoading` 指示器，避免空白页面

#### 搜索被索引阻塞
- 磁盘 I/O 移出写锁（`append_texts_to_disk` 无锁写入）
- 新增 `recover_read` 机制：try_read 失败后重试 60×50ms
- 统一锁顺序 idx→meta，消除死锁风险
- 验证：索引过程中搜索 0-2ms

#### 软件卡死（pdfium.dll 缺失）
- 缺失 pdfium.dll 时 panic 导致锁中毒，所有后续操作卡死
- 已通过 OnceLock 延迟初始化 + 友好错误提示修复

### ⚡ 性能优化

#### 语义向量生成 CPU 占用 80%+
- 进程级 `SetPriorityClass(BELOW_NORMAL_PRIORITY_CLASS)` via kernel32 FFI
- HTTP 线程恢复 `SetThreadPriority(THREAD_PRIORITY_NORMAL)`
- ONNX Runtime 32 线程全部继承 BelowNormal 优先级，不影响用户其他操作

### ✨ 新功能

#### OCR 结果缓存
- 索引重建时复用已有 OCR 结果，避免重复识别
- FNV hash 缓存键，除非 OCR 结果被删除否则不重复 OCR

#### 文件源移除同步清理
- 移除文件源时提醒将同步移除关联索引文件
- 用户确认后一并清理，避免残留无效索引

#### 后台索引进度可视化
- 页面底部 taskBar 实时展示后台索引/向量化进度
- 用户对后台操作有感知，不再"悄悄干"

#### 移除搜索栏向量生成按钮
- 索引和向量化步骤不再影响用户正常操作
- 全部转为后台非阻塞执行

### 📦 安装包

| 平台 | 文件 | 说明 |
|------|------|------|
| Windows | `Memex-Setup-1.2.0.exe` | Inno Setup 安装程序，x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | 免安装，一个文件通吃所有发行版 |

### 📝 许可

Apache-2.0 · Copyright 2026 JohenDeng

---

## English

### 🐛 Bug Fixes

#### "Find Similar" freezes search (critical)
- **Three-phase lock split**: Phase 1 briefly locks to get chunk list → Phase 2 fully lock-free cosine similarity computation → Phase 3 briefly locks for metadata, eliminating all blocking of search requests
- **Empty vector panic fix**: `vectors[0]` could be empty (dim=0) causing centroid index-out-of-bounds panic and thread death; now uses `iter().find(|v| !v.is_empty())` for safe dimension lookup
- **Frontend loading state**: added `similarLoading` indicator to avoid blank page after click

#### Search blocked by indexing
- Disk I/O moved out of write lock (`append_texts_to_disk` lock-free writes)
- Added `recover_read` mechanism: retries 60×50ms on try_read failure
- Unified lock ordering idx→meta, eliminating deadlock risk
- Verified: search during indexing completes in 0-2ms

#### App freeze (missing pdfium.dll)
- Missing pdfium.dll caused panic → lock poisoning → all subsequent operations frozen
- Fixed via OnceLock lazy initialization + friendly error message

### ⚡ Performance

#### Embedding generation CPU usage 80%+
- Process-level `SetPriorityClass(BELOW_NORMAL_PRIORITY_CLASS)` via kernel32 FFI
- HTTP threads restored to `SetThreadPriority(THREAD_PRIORITY_NORMAL)`
- ONNX Runtime 32 threads all inherit BelowNormal priority, no impact on user's other tasks

### ✨ New Features

#### OCR result caching
- Reuses existing OCR results on index rebuild, avoiding redundant recognition
- FNV hash cache keys; no repeat OCR unless results are deleted

#### File source removal cleanup
- Removing a file source now prompts that associated index files will be removed
- Cleanup executed after user confirmation, preventing stale index remnants

#### Background indexing progress visualization
- Bottom taskBar shows real-time indexing/embedding progress
- Users have visibility into background operations

#### Removed vector generation button from search bar
- Indexing and vectorization no longer interfere with normal operation
- All converted to background non-blocking execution

### 📦 Installers

| Platform | File | Notes |
|----------|------|-------|
| Windows | `Memex-Setup-1.2.0.exe` | Inno Setup installer, x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | No installation needed, single file for all distros |

### 📝 License

Apache-2.0 · Copyright 2026 JohenDeng

---

# v1.1.0 — 首个公开发布 / First Public Release

> Memex 本地知识库 + AI 记忆体，三平台首发。
>
> Memex — local knowledge base + AI memory. First release on all three platforms.

---

## 中文

### ✨ 核心功能

#### 混合检索引擎
- **BM25 倒排索引 + 中文 bigram**：无需分词，只言片语秒搜，毫秒级响应
- **语义向量检索**：bge-small-zh-v1.5 模型 + BM25 加权，RRF(k=60) 融合排序，意思相近也能匹配
- **相似文档推荐**：基于向量余弦相似度查找内容相近的文件
- **mmap postings + delta 增量索引**：内存占用从 2.7GB 降至 139MB，支持 18500+ 文件 / 713K chunks

#### 多格式解析（12 种）
- 文档：txt / md / html / csv / json
- Office：docx / xlsx / pptx
- PDF：pdfium-render 增强解析（复杂排版、表格、图片 PDF）
- 代码：rs / py / js / ts / go / java / c / cpp / sh
- 图片 OCR：rusto-rs + PP-OCRv6 Small（png / jpg / bmp / tiff / webp）

#### 多维分类与治理
- 维度+值标签体系（如 `技术栈=Rust`、`领域=交通`）
- 可信度状态机：Agent 标记可信度，≥ 0.85 走缓存加速
- **SHA-256 重复文件检测**：size → hash 分级扫描，保留最浅路径，一键清理冗余

#### AI 记忆体（MCP 协议）
- **13 个 MCP 工具**：搜索、阅读、相似文档、记忆(KV)、笔记(Markdown)、打标、统计
- **KV 记忆**：namespace + key 结构化存储，Agent 长期记忆
- **Markdown 笔记**：`data/notes/*.md`，可被索引进检索池
- **stdio + HTTP 双模式**：HTTP 模式支持多 Agent 共享同一知识库
- **记忆可视化界面**：浏览器内管理 Agent 记忆和笔记

#### 桌面体验
- **三平台原生应用**：Windows (Inno Setup) / macOS (Universal Binary) / Linux (AppImage)
- WebView2 窗口 / 系统托盘常驻 / 浏览器访问，三种使用模式
- **实时文件监听**：增量索引自动触发，新增文件秒级可搜
- 可视化界面：全局搜索、多维分类、统计面板、记忆管理、设置
- **文件夹浏览按钮**：原生文件选择器(rfd)，一键添加文件源
- MD 文件预览/编辑面板
- 数据导出/迁移：支持索引数据备份和迁移
- **自动更新**：Gitee 主源 + GitHub 备源双线路
- **OCR 进度展示**：页面底部实时显示 OCR 构建进度
- **OCR 并发限制**：限制 2 线程，避免过度占用 CPU/内存

#### 纯本地 & 隐私
- 不联网，不上传，不需要账号
- 数据目录在 exe 旁，透明可控（`MEMEX_HOME` 可覆盖）
- 仅绑定 `127.0.0.1`，不对外暴露

### 📦 安装包

| 平台 | 文件 | 说明 |
|------|------|------|
| Windows | `Memex-Setup-1.1.0.exe` | Inno Setup 安装程序，x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | 免安装，一个文件通吃所有发行版 |

### 🔧 技术栈

- **后端**：Rust 2021（bigram 倒排索引 + mmap postings + fastembed + ONNX Runtime）
- **前端**：Vue 3 + Vite（rust-embed 编译期嵌入 exe）
- **桌面**：wry + tao + tray-icon
- **PDF**：pdfium-render（运行时绑定）
- **OCR**：rusto-rs / PP-OCRv6 Small 非量化
- **协议**：MCP (JSON-RPC over stdio / HTTP)
- **CI**：GitHub Actions 三平台矩阵构建

### 📝 许可

Apache-2.0 · Copyright 2026 JohenDeng

---

## English

### ✨ Core Features

#### Hybrid Search Engine
- **BM25 inverted index + CJK bigram**: no tokenizer needed, search by fragments, millisecond response
- **Semantic vector search**: bge-small-zh-v1.5 model + BM25 weighting, RRF(k=60) fusion ranking, matches by meaning
- **Similar document recommendation**: cosine similarity-based, finds files with related content
- **mmap postings + delta incremental indexing**: memory footprint reduced from 2.7 GB to 139 MB, supports 18,500+ files / 713K chunks

#### Multi-Format Parsing (12 formats)
- Documents: txt / md / html / csv / json
- Office: docx / xlsx / pptx
- PDF: pdfium-render enhanced parsing (complex layouts, tables, image-based PDFs)
- Code: rs / py / js / ts / go / java / c / cpp / sh
- Image OCR: rusto-rs + PP-OCRv6 Small (png / jpg / bmp / tiff / webp)

#### Multi-Dimensional Classification & Governance
- Dimension + value tag system (e.g., `tech_stack=Rust`, `domain=traffic`)
- Confidence state machine: Agent reports confidence, ≥ 0.85 gets cache acceleration
- **SHA-256 duplicate file detection**: size → hash tiered scan, keeps shallowest path, one-click cleanup

#### AI Memory (MCP Protocol)
- **13 MCP tools**: search, read, similar docs, memory (KV), notes (Markdown), tagging, stats
- **KV memory**: namespace + key structured storage, Agent long-term memory
- **Markdown notes**: `data/notes/*.md`, indexed into the search pool
- **stdio + HTTP dual mode**: HTTP mode allows multiple Agents to share one knowledge base
- **Memory visualization UI**: manage Agent memories and notes in the browser

#### Desktop Experience
- **Three-platform native apps**: Windows (Inno Setup) / macOS (Universal Binary) / Linux (AppImage)
- WebView2 window / system tray / browser access — three usage modes
- **Real-time file watching**: incremental indexing auto-triggered, new files searchable in seconds
- Visual UI: global search, multi-dimensional classification, stats dashboard, memory management, settings
- **Folder browse button**: native file picker (rfd), one-click to add file sources
- Markdown preview/edit panel
- Data export/migration: index data backup and migration support
- **Auto-update**: Gitee primary + GitHub fallback dual-channel
- **OCR progress display**: real-time OCR build progress at the bottom of the page
- **OCR concurrency limit**: capped at 2 threads to avoid excessive CPU/memory usage

#### Fully Local & Privacy
- No internet, no uploads, no account required
- Data directory sits next to the exe, transparent and controllable (`MEMEX_HOME` override supported)
- Binds to `127.0.0.1` only, no external exposure

### 📦 Installers

| Platform | File | Notes |
|----------|------|-------|
| Windows | `Memex-Setup-1.1.0.exe` | Inno Setup installer, x86_64 |
| macOS | `Memex-macOS-universal.tar.gz` | Universal Binary (Intel + Apple Silicon) |
| Linux | `Memex-x86_64.AppImage` | No installation needed, single file for all distros |

### 🔧 Tech Stack

- **Backend**: Rust 2021 (bigram inverted index + mmap postings + fastembed + ONNX Runtime)
- **Frontend**: Vue 3 + Vite (embedded into exe at compile time via rust-embed)
- **Desktop**: wry + tao + tray-icon
- **PDF**: pdfium-render (runtime binding)
- **OCR**: rusto-rs / PP-OCRv6 Small non-quantized
- **Protocol**: MCP (JSON-RPC over stdio / HTTP)
- **CI**: GitHub Actions three-platform matrix build

### 📝 License

Apache-2.0 · Copyright 2026 JohenDeng
