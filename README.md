# octavia
轻量级工业边缘计算引擎，支持多协议设备接入、实时数据采集、数据过滤、流式计算、智能分析、异常报警与数据聚合，为工业物联网和数字孪生提供可靠的数据基础。

## 自动合并

给目标分支为 `main` 的 PR 打上 `auto-merge` 标签，`.github/workflows/auto-merge.yml` 会在 CI 验证通过后自动合并（PR 打上标签时也会检查一次，没有定时任务），按创建顺序：只合并 CI 全部通过、无冲突、非草稿的 PR；排在前面的 PR 没合并时，后面的 PR 都不合并。合并后删除已合并 PR 的源分支。也可以在 Actions 页面手动运行该 workflow。

## 开发

安装 rustup 和 mise 后，在仓库根目录执行以下命令。rustup 会按 `rust-toolchain.toml` 安装 Rust 工具链及 Wasm 目标，mise 按 `mise.toml` 安装 .NET SDK、Python、Node 和 Flutter。构建脚本自带 protoc。把 `~/.local/share/mise/shims` 加到 `PATH`（或在 shell 里 `mise activate`），之后 `dotnet`、`python`、`node` 用的就是 `mise.toml` 固定的版本。

```sh
mise trust && mise install

# 构建产品工作区及示例
cargo build --workspace --all-targets

# 构建独立工作区中的 Wasm 算子
cargo build --release --target wasm32-wasip2 --manifest-path processors/Cargo.toml

# 运行产品工作区测试
cargo test --workspace
```

`poc/` 已冻结，仅供参考。
