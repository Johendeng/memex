# Memex 项目约定

Rust 桌面全文检索工具（原 FreeDOC），Windows 优先（Inno Setup 安装包 + WebView2 前端）。所有 Agent 在本仓库工作时遵守：

## 版本与发布

- **发布流程用 `release.sh <version>`**（一步完成：preflight → frontend build → cargo release → ISCC 打包 → Gitee/GitHub Release → commit+tag）。`--local` 只构建不上传。
- **Owner 别名必须区分**：Gitee 是 `JohenTeng`，GitHub 是 `Johendeng`（历史坑：曾搞混导致上传失败，已修）。
- **push 留手动**：网络慢，agent 不要尝试 `git push`（会超时）；release.sh 也刻意不 push。
- GitHub 推送需 `http.sslBackend=openssl`（已全局配置，勿改回 schannel）。
- Cargo.toml / installer/memex.iss / start.bat 三处版本号需同步，release.sh 会校验。

## 架构（src/ 关键模块）

- **store.rs**：倒排索引核心，方案B + mmap postings + delta 增量（窗口模式内存 ~139MB）。
- **search.rs / vector.rs**：混合检索 = BM25 关键词 + bge-small-zh-v1.5 语义向量（embed.rs）+ RRF(k=60) 融合排序。
- **indexer.rs / density.rs / filter.rs**：三层文件选择（信息密度漏斗，零配置默认启用）。
- **mcp.rs**：15 个 MCP 工具对外暴露；httpd.rs：HTTP 模式（多 Agent 共享推荐）。
- **parser.rs / ocr.rs**：解析 + OCR；编码识别回写用 encoding_rs。
- **memories.rs**：记忆 tags 功能。

## 发布状态快照（2026-11 时点）

- v1.2.1 已双发布（Gitee Release 1312727 + GitHub Release 446110091）；当前开发版本 1.3.0（zero-config information-density funnel）。
- 构建 feature：`cargo build --release --features "pdfium ocr"`；需 models/（bge-small-zh + ocr）和三个 DLL 在位，release.sh preflight 会查。
