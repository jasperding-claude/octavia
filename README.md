# octavia
轻量级工业边缘计算引擎，支持多协议设备接入、实时数据采集、数据过滤、流式计算、智能分析、异常报警与数据聚合，为工业物联网和数字孪生提供可靠的数据基础。

## 文档

- [架构设计](docs/architecture.md)
- [阶段 1 设计](docs/phase1-design.md) 与 [阶段 1 验收](docs/phase1-acceptance.md)

## 目录

| 路径 | 内容 |
| --- | --- |
| `proto/` | sidecar 插件的 gRPC 契约 v1：`common`、`driver`、`storage`、`sink` |
| `wit/` | Wasm 算子接口 `octavia:processor@1.0.0` |
| `crates/octavia-sdk` | 插件 SDK：数据模型、质量码、生成的 gRPC 代码、sidecar 脚手架 |
| `crates/octavia-*` | 内核、插件宿主、配置、MCP、引擎、命令行（按阶段 1 里程碑逐步实现） |
| `processors/` | 官方 Wasm 算子，单独的 Cargo 工作区，编译目标 `wasm32-wasip2` |
| `tests/` | 跨进程集成测试与测试用插件 |
| `poc/` | 语言方案 PoC，冻结，不再修改 |

## 构建

工具版本由 `rust-toolchain.toml`（Rust）和 `mise.toml`（.NET、Python）固定。装好 [rustup](https://rustup.rs) 后，进入仓库目录 rustup 会按 `rust-toolchain.toml` 准备工具链；protoc 由构建脚本自带，不需要另装。

```bash
rustup toolchain install                  # 按 rust-toolchain.toml 安装 Rust、clippy、rustfmt 和 wasm 目标

# Rust 工作区
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check

# Wasm 算子（产物在 processors/target/wasm32-wasip2/release/*.wasm）
(cd processors && cargo build --release)
(cd processors && cargo clippy --release -- -D warnings && cargo fmt --all --check)
```

CI（`.github/workflows/ci.yml`）在每次推送和每个 PR 上执行同样的检查。

## 自动合并

给目标分支为 `main` 的 PR 打上 `auto-merge` 标签，`.github/workflows/auto-merge.yml` 会每 10 分钟自动合并它（非草稿、无冲突时；多个 PR 按创建时间从早到晚依次合并），并删除已合并 PR 的源分支。也可以在 Actions 页面手动运行该 workflow。
