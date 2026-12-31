# Octavia 阶段 1 设计：引擎内核（开源 MVP）

> 2026-12-16 · 阶段 1 的详细设计。上位文档是 [架构设计](architecture.md)，验收标准见 [阶段 1 验收](phase1-acceptance.md)。

阶段 1 交付一个可以在真实现场无人值守运行的引擎：Rust 内核、sidecar 与 Wasm 插件宿主、版本化配置、四个 Rust 驱动、C# 驱动宿主、Wasm 官方算子、SQLite 存储、MQTT 推送、MCP Server 和命令行。结束关口是仿真 1 万点位、1 秒周期，在真实网关上连续运行 72 小时稳定（见验收文档第 4 节）。

## 1. 范围

### 1.1 阶段 1 交付

| 模块 | 交付内容 | 架构文档章节 |
| --- | --- | --- |
| 内核 | 点位注册表、多扫描组调度器、设备连接状态机、实时总线、最新值缓存、报警状态机、事件总线、写前缓冲、看门狗 | 4.2、4.3、4.6、10.2 |
| 插件宿主 | 本地插件目录发现、`plugin.json` 清单、签名校验、sidecar 进程管理（本机套接字）、Wasm 运行时、算子单独重载 | 5.2、5.3 |
| 配置服务 | YAML/JSON 配置文档、JSON Schema 校验、版本历史、「校验 → 预演 → 应用」、差异、回滚 | 6.2 |
| 驱动 | Modbus TCP/RTU、OPC UA 客户端、MQTT 订阅、设备仿真器、本机监控（Rust sidecar）；C# 驱动宿主产品化 | 4.2、14 |
| 算子 | 官方 Wasm 算子 10 种（见 6.5）、管线模板 | 4.3 |
| 存储 | SQLite 存储 sidecar、点位级存储策略、查询降采样、保留期 | 4.4 |
| 输出 | MQTT Sink sidecar：双层话题、QoS、保留、遗嘱、TLS、断线补发 | 4.5 |
| MCP | rmcp Streamable HTTP；工具、资源订阅、节流通知；令牌鉴权、四个角色、审计 | 7 |
| 命令行 | `octavia`：状态、配置、设备点位、实时值、历史、报警、插件、令牌 | 4.7 |
| 部署 | linux-x64、linux-arm64、win-x64 构建；systemd 与 Windows 服务；多架构容器镜像 | 10.1 |

### 1.2 不在阶段 1

| 内容 | 放到 | 阶段 1 的替代做法 |
| --- | --- | --- |
| 本地控制台、内置 Web 控制台、Flutter 客户端 | 阶段 2 | 命令行 + 任意 MCP 客户端 |
| 引擎 OTA、`.ocpkg` 远程安装、插件并存与灰度切换（架构 5.4 完整流程） | 阶段 2 | 插件放进本地目录后重载；Wasm 算子支持单独重载与自动回滚 |
| 影子驱动、C# 驱动批量重写为 Rust | 阶段 2 | 配置格式为 `shadow` 字段预留位置，不实现 |
| 西门子 S7、HTTP/REST、Sparkplug B、通用串口自定义报文 | 阶段 2 | S7 先经 C# 驱动宿主运行原型驱动 |
| TDengine 等其他存储插件 | 阶段 2 起按需 | 只交付 SQLite |
| 跨点派生点（由多个点位计算的虚拟点） | 阶段 2 | 无；需要多点输入的算子接口，见 6.5 |
| 安装包签名、商业许可证 | 阶段 2 / 3 | 插件签名校验在阶段 1 实现，安装包为普通压缩包 |
| 配对流程、证书指纹固定 | 阶段 2（随客户端） | 本机生成管理员令牌，命令行在本机创建其他令牌 |

## 2. 代码仓库结构

产品代码放在仓库根目录的 Cargo 工作区，`poc/` 冻结为参考实现，不再修改。

```text
octavia/
├── Cargo.toml                 # 工作区
├── rust-toolchain.toml        # Rust 版本与编译目标
├── mise.toml                  # .NET、Python、Node、Flutter、CMake、Ninja、Java、gh、jq、actionlint 版本
├── proto/                     # gRPC 契约：common / driver / storage / sink
├── wit/                       # Wasm 算子接口 octavia:processor@1.0.0
├── crates/
│   ├── octavia-sdk/           # 插件契约、数据模型、生成的 gRPC 代码、sidecar 脚手架
│   ├── octavia-core/          # 注册表、调度器、总线、管线执行器、报警、事件、写前缓冲
│   ├── octavia-plugin-host/   # 插件发现、清单、签名、sidecar 监管、wasmtime
│   ├── octavia-config/        # 配置模型、Schema、版本库、差异、变更计划
│   ├── octavia-mcp/           # MCP 工具、资源、鉴权、审计
│   ├── octavia-engine/        # 可执行程序：组装、服务模式、启动顺序
│   └── octavia-cli/           # 命令行 octavia（MCP 客户端）
├── drivers/
│   ├── modbus/  opcua/  mqtt-sub/  simulator/  host/
├── storage/sqlite/
├── sinks/mqtt/
├── processors/                # 10 个官方算子，各自一个 crate，编译为 Wasm 组件（单独的 Cargo 工作区；M0 只有验证工具链的 passthrough）
├── dotnet/DriverHost/         # C# 驱动宿主（从 poc 迁移并产品化）
├── tests/                     # 跨进程集成测试与浸泡测试脚本（crate octavia-tests）
└── poc/                       # 冻结
```

公共约定：

- 测试与注释要求见验收文档第 1 节的 G-5 至 G-7：后端接口单元测试、数据库表注释与字段注释、前端自动化测试与 Playwright 测试。

- 工具版本由仓库根目录的两个文件固定，开发机、Codex 所在容器和 CI 用同一套：
  - `rust-toolchain.toml`：Rust 版本、`rustfmt` 与 `clippy` 组件、`wasm32-wasip2`（官方算子）和 `wasm32-unknown-unknown`（`poc/` 的算子）编译目标。这是 Rust 版本的唯一来源。Rust 由 mise 读取这个文件安装（`mise.toml` 的 `idiomatic_version_file_enable_tools = ["rust"]`，2026-12-29 定），没有 rustup 时 mise 先装好 rustup；改了这个文件后重新执行 `mise install`。
  - `mise.toml`：.NET SDK（C# 驱动宿主）、Python（`tools/soak` 等脚本）、Node。开发辅助工具（如 Codex CLI）不放这里。不在 `[tools]` 里写 Rust 版本，避免与 `rust-toolchain.toml` 重复（mise 通过上面的设置读取它）；阶段 2 已在这里加 Flutter（2026-12-25，见阶段 2 设计第 2 节）；2026-12-28 加 CMake、Ninja、Java（构建工具，版本跟仓库走）；2026-12-29 加 gh、jq、actionlint（本地查看 PR 与 CI、检查 workflow，CI 不在 Ubuntu runner 上时在本地验证也用它们）。
  - `mise.toml`、`rust-toolchain.toml` 里不写注释（2026-12-31 起代码和配置一律不写注释），版本的理由记在这里：CMake 固定 3.31（构建 open62541 的 OPC UA 互操作夹具和 Flutter Linux 桌面，4.x 不兼容 open62541 的旧 CMake 脚本）；Ninja 用于 Flutter Linux 桌面；Java 17 用于 Android 的 Gradle；`gh`、`jq`、`actionlint`、`shellcheck` 是开发与 CI 辅助工具；`rust-toolchain.toml` 的 `wasm32-wasip2` 用于官方算子，`wasm32-unknown-unknown` 用于 `poc/` 的算子。
  - 新环境的准备步骤：装好 mise，在仓库根目录执行 `mise trust && mise install`（Rust 和 rustup 一起装好），并把 `~/.local/share/mise/shims` 和 `~/.cargo/bin` 加到 `PATH`。
  - CI（自托管 runner，见 `docs/ci-self-hosted.md`）用 `jdx/mise-action` 按同一份 `mise.toml` 安装，Rust 也由它安装。Windows 仍在托管 runner 上用 `actions/setup-dotnet`。
  - protoc 不需要安装，构建脚本用 `protoc-bin-vendored` 自带。C 编译器、pkg-config、系统库的开发包、Xvfb、密钥环、Mosquitto、socat、musl-tools 等系统级依赖用系统包管理器安装，不交给 mise（2026-12-28 定：mise 只管能按用户目录安装、版本跟仓库走的工具）。
- `cargo clippy -D warnings` 与 `cargo fmt --check` 进 CI。
- 错误类型：库用 `thiserror`，可执行程序用 `anyhow`；日志用 `tracing`，默认 JSON 格式写入文件并按大小滚动。
- 每个 crate 有单元测试；跨进程行为（sidecar 崩溃、断线、配置应用）放在 `tests/` 的集成测试里。

## 3. 数据模型

### 3.1 值与质量码

```rust
pub enum Value { F64(f64), I64(i64), Bool(bool), Str(String) }

pub struct Sample {
    pub point: PointHandle,   // u32，引擎内部索引，配置应用后稳定
    pub source_ts: i64,       // 源时间戳，毫秒
    pub server_ts: i64,       // 引擎收到的时间，毫秒
    pub value: Value,
    pub quality: Quality,     // u16：高 2 位 Good/Uncertain/Bad，低位为子码
}
```

- 质量码沿用 OPC UA 的高位划分，子码在 `octavia-sdk` 里列成常量（通信失败、超时、配置错误、超量程、冻结、尖峰、无效值、算子错误）。
- 处理管线只处理数值（`F64`、`I64`、`Bool` 按 0/1）；`Str` 原样透传到存储和输出。
- `PointHandle` 由配置服务在应用配置时分配。`pointId`（永久身份，字符串）在配置里，handle 只在进程内使用。

### 3.2 事件

```rust
pub struct Event {
    pub id: Uuid,
    pub ts: i64,
    pub kind: EventKind,      // Alarm / DeviceState / PluginState / ConfigChange / Audit / Buffer / System
    pub source: String,       // 设备、点位、插件或调用者
    pub severity: Severity,   // Info / Warning / Minor / Major / Critical
    pub payload: serde_json::Value,
}
```

事件走单独的事件总线，存储和 MQTT Sink 都订阅它；报警、设备上下线、插件重启、配置变更、MCP 有副作用的调用都是事件。

## 4. 配置服务（octavia-config）

### 4.1 配置文档

格式沿用架构文档 6.2 的示例，YAML 与 JSON 等价。阶段 1 的顶层字段：

| 字段 | 内容 |
| --- | --- |
| `version` | 由配置服务写入，客户端提交时带上自己基于的版本号做乐观锁 |
| `node` | `id`、`name`、`site`、`tags` |
| `channels[]` | `id`、`driver`（插件 id + 版本范围）、`params`、`devices[]` |
| `devices[]` | `id`、`params`（如站号）、`scanGroups`（名称 → 周期）、`write: false`、`points[]`、`shadow`（预留） |
| `points[]` | `id`、`name`、`address`、`type`、`unit`、`scan`、`pipeline`、`storage`、`priority` |
| `pipelineTemplates` | 名称 → 算子列表，点位用 `tpl/<name>` 引用并可覆盖参数 |
| `storage[]` | 存储实例：插件、参数、保留期 |
| `sinks[]` | 输出实例：插件、参数、话题模板 |
| `engine` | MCP 监听地址、TLS、写前缓冲容量、日志级别 |

点位的 `storage` 与 `priority`：

- `storage`：`{ mode, deadband, period }`，默认 `mode: all`。`on-change` 用 `deadband`（绝对值，默认 0 表示任何变化都存），`sample` 必须给 `period`，且不小于该点位的扫描周期。四种策略的含义见 8.1。
- `priority`：`low`、`normal`、`high`，默认 `normal`。写前缓冲写满时先丢 `low` 的点位（5.4）。
- `engine.buffer`：`capacityBytes`（默认 1 GiB）、`segmentBytes`（默认 64 MiB）、`spillAfter`（默认 2 秒）。

大点表用 `points` 的 `generate` 简写批量生成（沿用 PoC 的做法），展开后与逐条写的点位等价。

### 4.2 校验

三层校验，任何一层失败都不进入应用：

1. 结构：整份文档按内置 JSON Schema 校验。
2. 插件参数：通道、存储、输出、算子的 `params` 按各插件 `Describe` 返回的 schema 校验。
3. 引用与约束：id 唯一、扫描组存在、模板存在、驱动与地址格式匹配（由驱动的 `ValidateAddress` 判断）、同一串口只被一个通道使用。

### 4.3 版本库

- 存放在数据目录 `config/`：每个版本一个文件 `v000042.yaml`，加一个 `current` 指针文件；写入用「写临时文件 → fsync → 原子改名」。
- 每个版本附带元数据：时间、提交者（令牌名）、说明、基于的版本。
- 默认保留最近 200 个版本，超出删最旧的。

### 4.4 变更计划与应用

`apply` 先算出变更计划，再按计划执行：

| 变更 | 影响范围 |
| --- | --- |
| 点位增删改（不含地址和类型） | 只更新注册表和管线，不重连设备 |
| 点位地址、类型、扫描组变化 | 重建该设备的扫描批次 |
| 设备参数变化 | 重连该设备 |
| 通道参数或驱动版本变化 | 重启该通道下所有设备的会话；驱动版本变化时启动新 sidecar |
| 存储、输出实例变化 | 重启该实例的 sidecar，期间数据进写前缓冲 |
| `engine` 段变化 | 标记为需要重启引擎，`apply` 拒绝执行，除非带 `--restart` |

应用后 30 秒内若出现驱动会话全部失败、sidecar 启动失败或管线加载失败，自动回到上一版本并产生 `ConfigChange` 事件。`dryRun` 只返回计划，不执行。

## 5. 内核（octavia-core）

### 5.1 线程与任务模型

```mermaid
flowchart LR
  SCH[扫描任务<br/>每设备每扫描组一个] --> BUS[(实时总线<br/>有界通道)]
  SUB[订阅流<br/>每设备一个] --> BUS
  BUS --> PIPE[管线执行器<br/>按设备分片]
  PIPE --> LATEST[(最新值缓存)]
  PIPE --> ALARM[报警状态机]
  ALARM --> EVT[(事件总线)]
  PIPE --> WAL[(写前缓冲)]
  WAL --> STO[存储消费者<br/>每存储实例一个]
  PIPE --> SINKQ[输出消费者<br/>每输出实例一个]
  EVT --> WAL & SINKQ
  LATEST --> MCP[MCP 订阅推送]
```

- 实时总线：每个消费者一个有界通道；消费者落后时按其策略处理（存储走写前缓冲不丢；输出走自己的断线缓存；MCP 订阅丢弃中间值只保留最新）。
- 管线执行器按设备分片到固定数量的工作任务（默认 = CPU 核数），同一设备的样本始终在同一任务上执行，保证有状态算子的顺序。
- 最新值缓存：`pointHandle → Sample` 的并发表，MCP 读和订阅只读它，不碰采集路径。

### 5.2 调度器与设备状态机

- 每个设备的每个扫描组一个 tokio 定时任务，按 `interval` + `MissedTickBehavior::Skip`，上一轮未完成时跳过本轮并计数。
- 一个扫描组的点位按驱动报告的「最大批量」切分为多个 `ReadBatch` 请求。
- 设备状态机：`Disconnected → Connecting → Online → Degraded → Backoff`。连续 3 次读失败进入 `Degraded`（点位质量置 Bad / 通信失败），重连失败进入 `Backoff`，退避 1 秒起、指数增长到 60 秒、加 ±20% 抖动。每次状态变化产生 `DeviceState` 事件。
- 订阅型设备（OPC UA 订阅、MQTT 订阅）不进调度器，由 `Subscribe` 流推送样本，断流按同一状态机重连。

### 5.3 报警状态机

报警分两半：判定在 Wasm 的 `alarm` 算子里（每个样本输出各级限值是否越限），状态在内核里。

- 每个报警条件（点位 × 级别 HH/H/L/LL）独立维护 `Normal → Pending → Active → Acknowledged → Cleared → Normal`。
- `Pending` 持续时间达到配置的延时才进入 `Active`；回到限内时由算子按回差（死区）判断恢复。
- 确认（`alarm.ack`）和屏蔽（`alarm.shelve`，带到期时间）经 MCP 操作，记录操作者。
- 活动报警表在内存中，每次变化同时写快照文件 `alarms.json`，引擎重启后恢复，避免重启后已确认的报警再次弹出。

### 5.4 写前缓冲

- 追加写的段文件（每段 64 MB），记录格式为「长度 + CRC32 + 编码后的批次」。
- 每个存储实例一个读游标，游标持久化；存储确认写入后游标前移，所有游标都越过的段被删除。
- 容量上限按字节配置（默认 1 GB），写满时先丢 `priority: low` 的点位，再丢最旧的段，每次丢弃产生 `Buffer` 事件。
- 正常情况下数据只在内存中经过；只有存储实例不可用或落后超过 2 秒时才落盘，避免无谓的磁盘写入。

### 5.5 看门狗与自愈

- 每个扫描任务、管线工作任务、消费者每秒更新心跳；10 秒无心跳视为停滞，重建该任务并产生 `System` 事件。重建本身不算推进，不刷新心跳；同一个任务在 10 秒内最多重建一次。
- 引擎作为服务运行时，由 systemd `WatchdogSec` 或 Windows 服务恢复策略兜底整个进程：引擎每 `WatchdogSec/4` 检查一次，只有全部心跳都在 `WatchdogSec/4`（限制在 2 到 5 秒）以内才向 systemd 报告存活。单元设置 `WatchdogSec=15`、`TimeoutAbortSec=5`、`RestartSec=2`：停滞后最多约 3.75 秒停止报告，15 秒后 systemd 判定超时并用 SIGABRT 终止进程（保留崩溃转储），最多等 5 秒，再过 2 秒重新拉起，最坏约 26 秒；内部重建能修好就不会走到这一步。
- 2026-12-30 现场 M10-03 发现：原先内部重建会刷新心跳，而判定阈值（`WatchdogSec/2` = 15 秒）比重建周期（10 秒）长，停滞的引擎一直向 systemd 报告存活。自动化测试用的 2 秒看门狗把两者的先后顺序反了过来，没能发现，所以补了按现场参数的测试。修复后复测：停滞到判定超时正好 20 秒（当时 `WatchdogSec=20`），但第一次终止时 Ubuntu 生成崩溃转储用了 15 秒，停滞到重新拉起共 37 秒；因此改为 `WatchdogSec=15` 并加 `TimeoutAbortSec=5`。同一次还发现 `service install` 重装时只做 `enable --now`，已在运行的旧引擎不会重启，改为 `enable` 加 `restart`。

## 6. 插件宿主（octavia-plugin-host）

### 6.1 插件目录与清单

```text
<数据目录>/plugins/
  octavia.driver.modbus/1.0.0/plugin.json  octavia-driver-modbus(.exe)  plugin.sig
  octavia.processor.scale/1.0.0/plugin.json  scale.wasm  plugin.sig
```

- 清单格式见架构文档 5.2；阶段 1 支持 `runtime: sidecar | wasm`。
- 数据目录参数（2026-12-24 补充）：sidecar 插件需要在数据目录下长期保存文件时（如 OPC UA 证书），在清单里声明 `"dataDirs": {"<参数名>": "<相对路径>"}`。引擎启动该插件的设备时，若设备参数里没有这个参数，就填入 `<数据目录>/<相对路径>` 的绝对路径，并确保目录存在。相对路径不能是绝对路径，不能含 `..`。引擎不再按插件 id 特殊处理。
- 配置里写插件 id + 版本范围（如 `octavia.driver.modbus@1.x`），宿主选满足范围的最高已安装版本。
- 签名：Ed25519，对清单和所有文件的 SHA-256 列表签名。受信公钥列表在 `<数据目录>/trust/`，官方公钥内置。`engine.devMode: true` 时跳过签名校验并在启动日志和 `node/health` 里明确标出。

### 6.2 sidecar 管理

- 本机套接字：Linux 用 Unix 域套接字，Windows 用命名管道（PoC 用的是本机 TCP）。宿主创建套接字路径，通过参数 `--listen <path>` 传给 sidecar。
- 启动顺序：拉起进程 → 等待套接字可连接（超时 10 秒）→ 调用 `Describe` 校验插件 id、版本、SDK 版本 → 标记为就绪。
- 崩溃重启：退避 0.5 秒起、最长 30 秒；10 分钟内重启超过 10 次标记为 `Failed`，停止重启并产生事件，需要手动 `plugin.restart` 或配置变更。
- 资源指标：每 5 秒采集每个 sidecar 的 RSS、CPU、重启次数，进入 `node/health`。
- 进程归属：Linux 上 sidecar 设置 `PR_SET_PDEATHSIG`，Windows 上放进 Job Object，引擎退出时 sidecar 一起退出。

### 6.3 Wasm 算子运行时

- 采用 WebAssembly 组件模型，接口定义见 6.4，wasmtime 版本固定在工作区。
- 每个算子实例有燃料上限（每批）和内存上限（默认 16 MB）；超限或 trap 时该批原样放行、质量码加「算子错误」子码。
- 连续 5 批出错，回滚到该算子的上一个已加载版本（沿用 PoC 已验证的行为）；没有上一版本时停用该算子并产生事件。
- 单独重载：`processor.reload` 加载新版本、调用 `snapshot` 导出旧实例状态、新实例 `restore` 后在两个批次之间原子切换。

### 6.4 接口契约

gRPC（`proto/`，包名 `octavia.*.v1`）：

| 文件 | 服务 | 方法 |
| --- | --- | --- |
| `common.proto` | — | `Sample`、`Value`、`Quality`、`Event`、`PluginInfo` |
| `driver.proto` | `Driver` | `Describe`、`ValidateAddress`、`OpenSession`、`CloseSession`、`ReadBatch`、`Write`、`Subscribe`（服务端流）、`Health` |
| `storage.proto` | `Storage` | `Describe`、`Open`、`WriteBatch`（返回已持久化的序号）、`Query`（含降采样参数）、`QueryEvents`、`Retain` |
| `sink.proto` | `Sink` | `Describe`、`Open`、`Publish`（批次 + 事件）、`Health` |

M0 定稿时补充的约定（以 `proto/` 为准）：

- 质量码在协议里是 `Quality { uint32 bits }`，只用低 16 位（protobuf 没有 16 位整数）；高 2 位为 3 或超出 16 位的值，转换成 SDK 的 `Quality` 时报错。子码常量在 `octavia-sdk` 的 `Quality` 里，按 1–8 编号。
- 驱动返回的采样只带点位句柄。存储与输出需要永久身份，由引擎在批次里给出：`storage.proto` 的 `StoredSample` 带 `point_id`，`sink.proto` 的 `SinkSample` 带 `device_id` 与 `point_id`（MQTT 输出用它们拼话题）。
- `OpenSession` 的参数是 `device_id` 与设备配置 JSON（`params_json`）。
- 事件类型与严重度枚举的 0 值是 `UNSPECIFIED`，转换时未指定的值报错。
- 生成代码通过 `octavia_sdk::proto::{common, driver, storage, sink}` 引用。
- M8 补充：`PointRef` 增加可选字段 `length`（`string` 类型点位的长度，单位为寄存器数），向后兼容。

相对 PoC 的 `driver.proto`：值改为 `Value` 联合类型；增加 `Write`、`Subscribe`、`ValidateAddress`、`Health`；`Describe` 增加 `max_batch`、`sdk_version`。

WIT（`wit/processor.wit`）：

```wit
package octavia:processor@1.0.0;

world processor {
  record sample { point: u32, ts: s64, value: f64, quality: u16 }
  record output { value: f64, quality: u16, keep: bool, %flags: u32 }

  export describe: func() -> string;                        // 名称、版本、参数 JSON Schema
  export configure: func(point: u32, params: string) -> result<_, string>;
  export process: func(batch: list<sample>) -> list<output>;
  export snapshot: func() -> list<u8>;
  export restore: func(state: list<u8>) -> result<_, string>;
}
```

`keep: false` 表示该样本被过滤（如死区内未变化）；`flags` 由报警算子用来输出各级限值的越限位。`flags` 是 WIT 关键字，在 `.wit` 文件里写作 `%flags`，生成的 Rust 字段名仍是 `flags`。

### 6.5 官方算子

| 算子 | 类型 | 参数 |
| --- | --- | --- |
| `scale` 线性换算 | 无状态 | `k`、`b`，或原始量程与工程量程 |
| `expr` 表达式 | 无状态 | 单变量表达式（四则、幂、开方、绝对值、三角、对数） |
| `null-filter` 空值过滤 | 无状态 | 丢弃或标 Bad：NaN、Inf、负值（可选） |
| `range` 量程检查 | 无状态 | 上下限；越界时标 Uncertain / 超量程，可选钳位 |
| `spike` 尖峰抑制 | 有状态 | 最大跳变幅度或 3σ 窗口；尖峰用上一个好值替代并标 Uncertain |
| `smooth` 平滑 | 有状态 | `mode`：滑动平均 / 中值 / 指数平滑；窗口或系数 |
| `deadband` 死区 | 有状态 | 绝对或百分比死区；未超出时 `keep: false` |
| `round` 修约 | 无状态 | 小数位数或有效数字 |
| `freeze` 冻结检测 | 有状态 | 持续时间、容差；冻结时标 Uncertain / 冻结 |
| `alarm` 限值判定 | 有状态 | HH / H / L / LL、回差；在 `flags` 输出越限位，延时由内核报警状态机处理 |

跨点派生点（架构 4.3）放到阶段 2：它需要多点输入的算子接口，WIT 1.0 只定义单点批量接口。

## 7. 驱动

所有驱动都是实现 `driver.proto` 的 sidecar，用 `octavia-sdk` 里的 sidecar 脚手架（参数解析、套接字监听、日志、`Describe` 模板）。

| 驱动 | 实现 | 阶段 1 范围 |
| --- | --- | --- |
| `octavia.driver.modbus` | tokio-modbus | TCP 与 RTU；功能码 1/2/3/4 读、5/6/15/16 写；地址格式沿用原型；连续地址合并批量读；RTU 由通道独占串口，同一通道下多个站号串行访问 |
| `octavia.driver.opcua` | async-opcua 0.19（纯 Rust，2026-12-17 评估选定） | 浏览不做；按 NodeId 读、写；订阅（监视项 + 采样间隔）；安全策略 None 与 Basic256Sha256；用户名密码与匿名登录 |
| `octavia.driver.mqtt-sub` | rumqttc | 订阅话题，按配置的 JSON 路径把载荷映射到点位；支持 TLS |
| `octavia.driver.simulator` | 自行实现 | 架构 4.2 的 8 种波形可叠加；CSV 回放；全部 8 种故障类型；`simulator.inject_fault` 经 `Write` 通道下发到 sidecar |
| `octavia.driver.host` | sysinfo | 架构 4.2 列出的全部点位；Linux 与 Windows；容器中读 cgroup v1 / v2 限额；拿不到的点位质量为 Bad；默认周期 5 秒；默认配置中启用 |
| C# 驱动宿主 | .NET 10，从 `poc/dotnet` 迁移 | 驱动工厂登记原型驱动；ReadyToRun 发布；限制 GC 堆（`GCHeapHardLimit`，默认 256 MB）并关闭服务器 GC；只在配置用到时由宿主拉起 |

Modbus 地址格式（兼容原型的 `40001` 写法）：

- 五位或六位 Modicon 地址，首位决定区域：`0xxxx` 线圈（读 FC1，写 FC5/15）、`1xxxx` 离散输入（FC2，只读）、`3xxxx` 输入寄存器（FC4，只读）、`4xxxx` 保持寄存器（读 FC3，写 FC6/16）。偏移 = 地址 − 区域起点（如 `40001` → 保持寄存器 0）。六位写法（`400001`）用于偏移超过 9999 的寄存器。
- 位访问：`40001.3` 表示保持寄存器 0 的第 3 位（0 = 最低位），只读。
- 点位 `type`：`bool`、`int16`、`uint16`、`int32`、`uint32`、`float32`、`int64`、`uint64`、`float64`、`string`（`string` 需要 `length`，单位为寄存器数）。多寄存器类型的字序由设备参数 `wordOrder: big | little`（默认 `big`，即高字在前）决定，字节序固定为大端。
- 值的映射：`Value` 没有无符号 64 位和数组类型，`uint64` 超出 `i64` 范围时以十进制字符串输出；多线圈写（FC15）的值用 JSON 布尔数组字符串表示，如 `"[true,false,true]"`。
- 批量合并：同一扫描组、同一区域、地址连续或间隔不超过 `maxGap`（设备参数，默认 8 个寄存器）的点位合并为一次读，单次不超过协议上限（寄存器 125、线圈 2000）。

OPC UA 库已于 2026-12-17 评估选定 async-opcua 0.19，原始数据见 `drivers/opcua/EVALUATION.md`。两个库在订阅、Basic256Sha256 和读 1000 个节点的耗时上都达标（中位数均不到 1 毫秒，差距在测量误差内）。选 async-opcua 的理由：服务器重启后能自动恢复订阅（约 475 毫秒），open62541 需要应用自己重建；构建只需要 Rust 工具链，open62541 要 C 编译器、CMake 和 libclang，Windows 和 ARM 交叉编译更麻烦。两者许可证都是 MPL-2.0。

OPC UA 证书目录默认是 `<数据目录>/pki/opcua`：驱动清单声明 `"dataDirs": {"pkiDir": "pki/opcua"}`，引擎据此在启动驱动时传入 `pkiDir` 参数（见 6.1 节）。被拒绝的服务器证书存进 `rejected/`，人工核对指纹后原样移到 `trusted/` 才放行。

## 8. 存储与输出

### 8.1 SQLite 存储 sidecar

- 表结构：`samples(point_id INTEGER, ts INTEGER, value REAL, quality INTEGER, server_ts INTEGER)` 按天分表（2026-12-24 去掉了只在进程内有意义的 `handle` 列；之前建的日表仍可读）（`samples_20261216`），保留期删除直接删表，避免大范围 `DELETE`。字符串值单独一张表。点位 id 映射在 `points` 表。
- 写入：WAL 模式，`synchronous=NORMAL`，每批一个事务，预编译语句批量插入；页缓存上限 64 MB（针对 PoC 发现的内存缓慢增长）。
- 存储策略在引擎侧执行，sidecar 只管写：`all`、`on-change`（带死区）、`sample`（按周期抽样）、`alarm-only`。
- 查询降采样：`Query` 带 `buckets` 参数时，按时间分桶返回每桶 min / max / avg / last，返回行数不超过桶数。
- 事件表 `events`，按时间与类型索引。
- 每张表和每个字段都写注释（验收条件 G-6）：注释写在 `CREATE TABLE` 语句内的 `--` 行里，SQLite 会原样保存在 `sqlite_schema` 中，可以从库里查到。

### 8.2 MQTT Sink sidecar

- rumqttc（架构文档 4.5 写的 MQTTnet 是 .NET 库，Rust 侧改用 rumqttc）。
- 话题沿用原型的双层结构：设备批量 JSON `{prefix}/{node}/{device}` + 逐点位 `{prefix}/{node}/{device}/{point}`，模板可配置，两层可分别开关。
- QoS 0/1、保留消息、遗嘱（引擎离线）、TLS（CA、客户端证书）、用户名密码。
- 断线缓存：sidecar 内的磁盘队列，容量可配，恢复后按序补发；队列写满丢最旧并上报。
- 事件（报警等）发布到 `{prefix}/{node}/events`。
- 消息格式（原型发布的消息样本不在本仓库，先按下述定义实现；拿到原型样本后再比对、补齐字段）：
  - 设备批量 `{prefix}/{node}/{device}`：`{"node":"line3-edge-01","device":"press-01","ts":1765880000000,"points":[{"id":"p_7f3a","name":"主缸压力","unit":"MPa","value":21.5,"quality":"good","qualityCode":0,"ts":1765880000000}]}`。一次采集批次中同一设备的样本合成一条消息。
  - 逐点位 `{prefix}/{node}/{device}/{point}`：上面 `points` 数组里的单个对象，外加 `node`、`device`。
  - `value` 按值类型输出为 JSON 数字、布尔或字符串；`NaN`、`±Inf` 输出为 `null`。`quality` 是 `good` / `uncertain` / `bad`，`qualityCode` 是完整的 16 位质量码。`ts` 是源时间戳（毫秒）。
  - 事件 `{prefix}/{node}/events`：`{"id","ts","kind","source","severity","payload"}`，`kind`、`severity` 用小写英文名。
  - `name`、`unit` 可按输出实例参数 `fields` 关闭（对应原型的 `outputTag` / `outputTagCn`）。

## 9. MCP Server（octavia-mcp）

### 9.1 传输与鉴权

- rmcp，Streamable HTTP，单端点 `/mcp`。默认只监听 `127.0.0.1:7420`，此时允许明文 HTTP；监听非回环地址时必须开启 TLS（首次启动生成自签证书，可替换为自有证书）。
- 令牌：首次启动生成管理员令牌，写入只有服务账户可读的文件 `<数据目录>/admin.token`。其他令牌由 `octavia token create --role <角色>` 创建，只保存哈希。
- 角色：查看者、操作员、工程师、管理员，权限到工具级别（见 9.2）。
- 审计：每次有副作用的调用产生 `Audit` 事件，记录令牌名、工具、参数摘要、结果。

### 9.2 工具

| 工具 | 说明 | 最低角色 |
| --- | --- | --- |
| `node.health`、`node.info` | 运行状态、版本、引擎与插件进程资源、队列、数据目录剩余磁盘（内核自监控，始终可用） | 查看者 |
| `config.get`、`config.history`、`config.diff` | 当前配置、版本列表、两个版本的差异 | 查看者 |
| `config.validate`、`config.apply`（含 `dryRun`）、`config.rollback` | 校验、应用、回滚 | 工程师 |
| `device.list`、`device.get`、`point.list` | 设备状态、点位清单 | 查看者 |
| `point.read` | 最新值（多点） | 查看者 |
| `point.write` | 写设备值；设备 `write: true` 时才可用 | 工程师 |
| `history.query`、`events.query` | 历史值（可降采样）、事件 | 查看者 |
| `alarm.list`、`alarm.ack`、`alarm.shelve`、`alarm.unshelve` | 活动报警、确认、屏蔽、手动解除屏蔽 | 查看者 / 操作员 / 操作员 / 操作员 |
| `plugin.list`、`plugin.restart`、`processor.reload` | 已安装插件与进程状态、重启 sidecar、重载算子 | 查看者 / 工程师 / 工程师 |
| `simulator.inject_fault` | 对仿真设备触发故障 | 操作员 |
| `token.list`、`token.create`、`token.revoke` | 令牌管理（`token.create` 只在创建时返回一次明文，供 `octavia token create` 使用） | 管理员 |

所有工具带 JSON Schema 与 `readOnlyHint` / `destructiveHint` 标注。PoC 的 `sidecar_kill` 改名 `sidecar.kill`，只在 `--dev-mode` 下注册，需要管理员。

- `simulator.inject_fault` 通过驱动的 `Write` 写仿真设备的保留地址 `_fault` 实现，仿真驱动不需要额外接口。
- 审计的参数摘要逐字段记录：短的标量原样记录（如写入的点位和值、确认的报警 id、回滚的版本号），大的文档或数组只记录大小和 SHA-256，名称像令牌、密码、密钥的字段一律记为 `<redacted>`。

### 9.3 资源与订阅

| 资源 | 内容 | 推送 |
| --- | --- | --- |
| `octavia://node/health` | 同 `node.health` | 每 5 秒 |
| `octavia://devices/{id}/live` | 该设备全部点位最新值 | 变化时，按订阅者声明的最小间隔合并（默认 1 秒，下限 250 毫秒；在 URI 上用 `?minIntervalMs=` 声明），通知的 `_meta.points` 只含变化的点 |
| `octavia://alarms/active` | 活动报警 | 变化时 |
| `octavia://events/recent` | 最近 500 个事件 | 新事件时 |
| `octavia://config/current` | 当前配置 | 应用或回滚后 |
| `octavia://plugins` | 插件与进程状态 | 变化时 |

## 10. 命令行（octavia-cli）

`octavia` 是一个 MCP 客户端，连接地址和令牌来自参数、环境变量 `OCTAVIA_URL` / `OCTAVIA_TOKEN` 或本机的 `admin.token`。子命令一一对应 MCP 工具：

```text
octavia status
octavia config get|validate|apply|diff|history|rollback  [-f file] [--dry-run]
octavia device list|get   octavia point list|read|write
octavia history <point> --from --to [--buckets N] [--csv]
octavia alarm list|ack|shelve   octavia events [--follow]
octavia plugin list|restart   octavia processor reload <id> <path>
octavia simulator fault <device> <type> [--for 30s]
octavia token create|list|revoke
octavia service install|uninstall|start|stop     # 本机，不走 MCP
```

输出默认是对齐的表格，`--json` 输出原始 JSON，便于脚本使用。

## 11. 部署

- 构建目标：linux-x64、linux-arm64（glibc 与 musl 各一份）、win-x64。C# 驱动宿主单独打包，作为可选组件。
- 交付形式：压缩包（引擎、命令行、官方插件目录、默认配置、systemd 单元文件）；Docker 多架构镜像。
- 服务：Linux 用 systemd（`Type=notify` + `WatchdogSec=15` + `TimeoutAbortSec=5`；`service install` 重装时重启服务，新程序和新设置立即生效）；Windows 用 `windows-service` crate 注册服务并配置失败后重启。
- 数据目录：Linux `/var/lib/octavia`，Windows `%ProgramData%\Octavia`，可用 `--data-dir` 覆盖。

M10 实现补充（2026-12-22）：

- 压缩包布局：`bin/`（引擎、命令行）、`plugins/`（全部官方插件，已签名）、`trust/`（签名公钥）、`config/default.yaml`（只启用本机监控设备）、`systemd/octavia.service`、README、LICENSE。由 `cargo xtask package --target <三元组>` 生成；C# 驱动宿主由 `cargo xtask package-dotnet --rid <rid>` 单独打包。
- 安装根目录：可执行文件所在目录叫 `bin` 时取它的上一级，否则取可执行文件所在目录。引擎从根目录的 `plugins/` 发现插件，同时信任根目录 `trust/` 与数据目录 `trust/` 里的公钥；数据目录还没有配置时，把根目录的 `config/default.yaml` 应用为第 1 版，已有配置不覆盖。
- 签名：发布流程用仓库密钥 `OCTAVIA_SIGNING_KEY` 签名；没有时用开发密钥并给出警告。官方私钥的保管方式仍待定（第 13 节），代码里保留 `TODO(official-key)`。
- musl 构建：需要 musl-tools，xtask 自动设置 `CC_<三元组>=musl-gcc`（`aws-lc-sys` 需要 C 编译器）。
- Docker 镜像：构建阶段用 musl 打包，运行阶段用 `gcr.io/distroless/static-debian12:nonroot`，安装在 `/opt/octavia`，压缩后约 45 MB；监听 `0.0.0.0:7420` 并自动开启 TLS。
- 冒烟测试 `cargo xtask smoke <压缩包>` 按服务的方式只传 `--data-dir` 启动引擎；`cargo xtask docker-test <镜像>` 执行 M10-04。发布流程（`release.yml`，tag 或手动触发）在 5 个目标上打包并全部跑冒烟测试，构建多架构镜像并跑 M10-04；PR 上的 CI 只打 Linux x64 包并跑冒烟测试。

## 12. 里程碑

每个里程碑 1–2 周，结束时按验收文档对应小节验收，通过后再开始下一个。工期是一个人配合 AI 的粗估，合计约 16 周（4 个月），其中 M10 的 72 小时浸泡和真实设备复测必须在现场完成。

| 里程碑 | 内容 | 依赖 | 粗估 |
| --- | --- | --- | --- |
| M0 工程骨架 | 工作区、CI（构建、测试、clippy、fmt）、`proto/` 与 `wit/` v1、`octavia-sdk`、sidecar 脚手架 | — | 1 周 |
| M1 配置服务 | 第 4 节全部：模型、Schema、版本库、差异、变更计划、回滚 | M0 | 1.5 周 |
| M2 插件宿主 | 第 6.1–6.2 节：发现、清单、签名、本机套接字、sidecar 监管与指标 | M0 | 1.5 周 |
| M3 采集主路径 | 调度器、设备状态机、实时总线、最新值缓存、看门狗；仿真器驱动 | M1、M2 | 1.5 周 |
| M4 处理管线 | Wasm 组件运行时、10 个官方算子、模板、质量码、单独重载与自动回滚 | M3 | 1.5 周 |
| M5 报警与事件 | 报警状态机、确认与屏蔽、事件总线、报警快照恢复 | M4 | 1 周 |
| M6 存储 | 写前缓冲、SQLite sidecar、存储策略、降采样查询、保留期 | M3、M5 | 1.5 周 |
| M7 MCP 与命令行 | 第 9、10 节全部 | M1–M6 | 1.5 周 |
| M8 驱动 | Modbus TCP/RTU、OPC UA（含库评估）、MQTT 订阅、本机监控；C# 驱动宿主产品化 | M3 | 2.5 周 |
| M9 MQTT 输出 | 第 8.2 节 | M3、M5 | 1 周 |
| M10 部署与关口 | 构建与服务安装、真实网关 72 小时浸泡、真实设备复测 | 全部 | 1.5 周 + 浸泡 |

```mermaid
flowchart LR
  M0 --> M1 & M2
  M1 & M2 --> M3
  M3 --> M4 --> M5
  M3 & M5 --> M6
  M3 --> M8
  M3 & M5 --> M9
  M1 & M6 --> M7
  M7 & M8 & M9 --> M10
```

M8 只依赖 M3，可以和 M4–M7 交错进行。

### 12.1 工作方式

- 每个里程碑开始前，我（Claude）把本文对应小节拆成交给 Codex 的任务说明：要改的 crate、接口、要写的单元测试、验收用例编号。
- Codex 实现代码和单元测试，并自己运行构建、测试、clippy、fmt 等检查，跑通后交回；我根据 Codex 的报告、本地 CI（`tools/local-ci.sh`）和 PR 上的 CI 结果按验收文档逐条核对、审查代码（必要时抽查用例），未通过的退回修改。
- 需要真实硬件的用例（验收文档里标为「现场」）由你执行，我准备步骤和记录表。
- 一个里程碑同一时间只由一个会话负责，开工前先确认没有别的会话或打开的 PR 在做同一个里程碑，避免两套实现互相冲突。
- 开 PR 前先把最新的 `main` 合入工作分支，解决冲突，本地 CI 通过并验收后再推送；PR 上的 CI 在 GitHub 托管 runner 上运行（仓库 2026-12-30 公开后恢复），带 `auto-merge` 标签的 PR 按创建顺序在 CI 通过、无冲突时合并；前面的 PR 没合并时后面的都不合并。

## 13. 待确认问题

| 问题 | 影响 | 需要在何时确定 |
| --- | --- | --- |
| 72 小时浸泡用哪台网关（型号、CPU、内存、系统） | 性能指标的目标值、是否需要 musl 构建 | 已定（2026-12-24）：x86_64 N97 / N100 无风扇工控机，8 GB 内存、256 GB 以上工业级 NVMe，用 musl 安装包；之后再做一次 ARM64 浸泡。详见 [gateway-selection.md](gateway-selection.md) |
| 手头有哪些真实设备可用于复测（Modbus PLC、OPC UA 服务器、RS-485 转换器） | M8 与 M10 的现场用例能否执行 | 已定（2026-12-16）：暂按没有处理。M8 的自动化用例全部用软件仿真（Modbus 仿真从站、socat 虚拟串口、open62541 测试服务器）；现场用例 M8-04、M8-10 挪到 M10 与浸泡一起做，有设备后再补测 |
| 官方签名私钥的保管方式 | M2 的签名流程与 CI 发布 | M2 之前 |
| 原型的 C# 驱动里，阶段 1 必须经宿主跑通的是哪几种 | M8 的 C# 宿主验收范围 | 已定（2026-12-16）：原型驱动源码不在本仓库（`poc/dotnet` 只有仿真驱动）。M8 只把宿主产品化，用仿真驱动验收；原型驱动在源码放进仓库后逐个迁移 |
