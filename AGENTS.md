# Codex 工作规则

本仓库由 Claude 和 Codex 分工协作。Claude 的规则在 `CLAUDE.md`，这里是 Codex 的。

## 分工

| 角色 | 负责 |
| --- | --- |
| Claude | 设计、文档（`docs/`）、写任务说明、验收、开 PR |
| Codex | 按任务说明写代码和单元测试，自己运行构建与全部检查，跑通后交回报告 |

- 任务说明由 Claude 写，交给 `codex exec`。说明里没写的设计决定，以对应阶段的设计文档（`docs/phase1-design.md`、`docs/phase2-design.md`）为准；两者都没写的，选最简单正确的做法，并在报告的「Deviations」里说明。
- 和设计不一致的地方（验收条件 G-4），不要自己改文档，写进「Deviations」，由 Claude 决定改代码还是改设计。

## 不要做的事

- 不提交（`git commit`）、不推送、不开 PR。提交由 Claude 在验收通过后做。
- 不修改：`docs/`、`poc/`（冻结）、`rust-toolchain.toml`、`mise.toml`、`.github/workflows/auto-merge.yml`、`CLAUDE.md`、`AGENTS.md`。

## 交回前必须全部通过

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

改了 `processors/` 时，还要跑该工作区的 fmt、clippy（`--target wasm32-wasip2`）、test 和 `cargo build --release --target wasm32-wasip2`。

交回前最后跑一遍 `tools/local-ci.sh`（`mise run local-ci`），它按改动范围依次执行与 CI 相同的检查，最后打印汇总；把汇总贴进报告。PR 上还会在 GitHub 托管 runner 上跑完整 CI（含 Windows）。

代码仍要能在 Windows 上构建，平台相关的代码（文件权限、信号、命名管道）用 `cfg` 区分。

改了 `client/`（Flutter 客户端，阶段 2 起）时，还要在对应目录跑：

```bash
dart format --set-exit-if-changed .
flutter analyze          # 纯 Dart 包用 dart analyze，零问题
flutter test             # 纯 Dart 包用 dart test
```

以及任务说明里列出的集成测试、`flutter build linux`、`flutter build web` 和 Playwright 测试。Flutter 版本由 `mise.toml` 固定，用 mise 安装的 `flutter`。Windows、macOS、Android、iOS 的构建在当前环境做不了，写代码时用 `Platform` / `kIsWeb` 判断隔离平台差异，报告里注明未验证。

## 代码与测试要求

摘自 `docs/phase1-acceptance.md` 与 `docs/phase2-acceptance.md` 第 1 节，完整内容以那里为准：

- 验收用例里标为「自动」的，每条都有测试，测试名包含用例编号（如 `ac_m6_03_short`）。
- 代码里不写注释（2026-12-31 起，`tools/lint/no-comments.py` 在 CI 里检查）：用清楚的命名、小函数和常量表达意图。只保留程序要读的指令（shebang、`# shellcheck`、Dart 的 `// ignore:`、Rust 属性）和 G-6 要求的表与字段注释。
- 除测试外不用 `unwrap()`；不引入未说明的 `unsafe`；不在 tokio 运行时上做阻塞调用（文件 I/O、SQLite、Wasm 调用放到 `spawn_blocking` 或专用线程）。
- 每个 gRPC 方法、MCP 工具、命令行子命令都有单元测试，至少一次成功调用、一次错误输入（G-5）。
- 每张数据库表和每个字段都有注释，说明用途、单位、取值范围，并有自动测试检查（G-6）。这些是 `CREATE TABLE` 字符串里的 SQL 注释，属于数据，不受「不写注释」的限制。
- 有前端时：widget / integration 测试，浏览器界面用 Playwright（G-7，阶段 2 起）。Dart 测试名与 Playwright 测试标题包含用例编号（如 `c2_03 server limit`）；客户端集成测试连接真实引擎，不用伪造的 MCP 服务端（G-8、G-9）；界面文案中英文两套，不写死在组件里（G-10）。
- 长时间测试（几十分钟以上）标 `#[ignore]`，时长用环境变量控制，另写一个进默认测试的短版本；默认测试套件的总时长要保持在合理范围。
- 跨进程的集成测试放在 `tests/` crate（`tests/tests/mN.rs`），单元测试放在各 crate 里。

## 交回报告

用英文或中文都可以，包含：

1. 改动概要（按 crate）。
2. 上面三条检查的结果，以及每条验收用例对应的测试和结果（含性能数字）。
3. Deviations：和任务说明或设计不一致的地方及原因；没跑的长测试。
