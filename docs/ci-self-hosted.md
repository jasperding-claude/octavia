# CI：GitHub 托管 runner 与自托管 runner

**2026-12-30 起，仓库公开，PR 上的 CI 全部回到 GitHub 托管 runner。** 公开仓库的托管 runner 免费，不再受账单限制。

- 每个 PR 和每次推送到 `main`：CI（Linux、Windows 构建与全部测试、Linux x64 打包冒烟、现场脚本自测）；改了 `client/` 时再跑 Client（Linux、Web、Playwright、真实引擎集成测试，Android、macOS、iOS、Windows 构建）。只改 `docs/` 和根目录 `.md` 的 PR 只跑一个检测作业，其余显示为 skipped。
- auto-merge 在托管 runner 上运行，把所有打开的 PR 按编号排队：带 `auto-merge` 标签、检查全部通过、没有冲突的依次合并；排在前面的 PR 没打标签、没通过或有冲突时，后面的都不合并，关闭它才放行（2026-12-31 定）。合并后删除 PR 所在的分支。只改文档的 PR 也照常合并。
- 本地 CI（`mise run local-ci`，`tools/local-ci.sh`）保留，推送前跑一遍反馈更快，但合并以 PR 上的 CI 为准。
- 自托管 runner 只做托管 runner 做不了的事，而且**只能手动触发**（见第 2 节「公开仓库的安全规则」）。

历史：2026-12-28 因托管 runner 账单问题改用两台自托管 runner；2026-12-29 因 Ubuntu runner 掉线，改为不在 GitHub 上跑 CI、开 PR 前只靠本地 CI 把关、auto-merge 直接合并；2026-12-30 仓库公开后恢复为现在的做法。

## 1. runner 与分工

| runner | 跑什么 | 怎么触发 |
| --- | --- | --- |
| GitHub 托管 `ubuntu-latest` | CI 的 Linux 检查、打包冒烟、现场脚本自测；Client 的 Linux / Web / Playwright / 集成测试、Android 构建；auto-merge | PR、推送到 `main`、手动 |
| GitHub 托管 `windows-latest` | CI 的 Windows 检查；Client 的 Windows 构建 | 同上 |
| GitHub 托管 `macos-latest` | Client 的 macOS、iOS 构建 | 推送到 `main`、手动（改了 `client/` 时）；PR 上不跑：托管 macOS runner 经常排不上，取消的作业会挡住 auto-merge |
| 自托管 `MacBook-Pro`（`self-hosted, macOS, ARM64, octavia`） | C3 帧耗时（需要 GPU，见阶段 2 验收文档第 2 节） | 只能手动：Actions → Client → Run workflow，勾选 `perf` |
| 自托管 `jiebing-ubuntu-01`（`self-hosted, Linux, X64, octavia`） | 长测（约 4 小时 20 分钟） | 只能手动：Actions → Long tests → Run workflow |

**长测（手动触发）。** `.github/workflows/long-tests.yml` 在 Ubuntu 自托管 runner 上用 release 构建跑全部 `#[ignore]` 长测（M3-09、M3-01、M4-08、M6-01、M6-03、M6-06、M6-08、M8-01、M8-08、M8-15、M9-04、M10-06），默认参数下约 4 小时 20 分钟。可以只选部分用例、改时长；跑完在运行页面生成汇总表并上传日志。

托管 runner 的 Linux 根分区只有十几 GB，完整构建要约 30 GB：作业开头删掉用不到的预装软件，把 `target/` 和 `processors/target` 用符号链接放到更大的 `/mnt` 盘上，所有用 `target/...` 的路径不用改。

## 2. 规则

- **公开仓库的安全规则（2026-12-30 定）。**
  - 任何人都能从 fork 提 PR。PR 触发的作业（`pull_request`、`pull_request_target`）一律只用 GitHub 托管 runner，**不能**指定自托管 runner：否则陌生人的代码会在你的机器上运行。
  - 自托管 runner 上的作业只用 `workflow_dispatch`（只有有写权限的人能触发），或者用 `if:` 限定为手动触发。
  - `pull_request_target` 拿得到写权限，所以 auto-merge 只调用 API，不检出、不运行 PR 的代码。
  - 在仓库设置里打开：Settings → Actions → General → Fork pull request workflows → Require approval for all external contributors。陌生人的 PR 要你批准后才跑 CI。
- **托管 runner 用 `sudo apt-get install` 装系统包，自托管机器不用。** 自托管机器上的系统依赖按第 3 节预先装好；workflow 只检查是否齐全。只在托管 runner 上删除预装软件腾空间。
- **工具链版本跟仓库走。** Rust 由 mise 按 `rust-toolchain.toml` 安装（`mise.toml` 里设了 `idiomatic_version_file_enable_tools = ["rust"]`，没有 rustup 时 mise 先装好；Windows 托管 runner 用预装的 rustup，同样读 `rust-toolchain.toml`）；.NET（Windows 用 `actions/setup-dotnet`）、Python、Node、Flutter、CMake、Ninja、Java、shellcheck 由 mise 按 `mise.toml` 安装（`jdx/mise-action`）。`gh`、`jq`、`actionlint` 也在 `mise.toml` 里供本地使用；托管 runner 自带 `gh` 和 `jq`，auto-merge 直接用。Android 构建用的 Android SDK 由 mise 安装，版本写在 workflow 里，不进 `mise.toml` 的原因见 3.3。
- **格式与静态检查（2026-12-31 起，作业 `lint`）。** 每个 PR 检查 `cargo fmt`（两个工作区）、全部 shell 脚本的 shellcheck（`poc/` 冻结，不查）、actionlint；Dart 的 `dart format` 在 Client 的 linux 作业里检查。禁止注释（2026-12-31 起）：`tools/lint/no-comments.py` 检查全部代码和配置文件（Rust、Dart、C#、JS、Kotlin、Swift、C/C++、proto、WIT、shell、Python、YAML 含 workflow 的 `run:` 脚本、TOML、gitignore、Dockerfile），会识别字符串，只放行 shebang、`# shellcheck`、Dart 的 `// ignore:`、Rust 属性和 G-6 的建表 SQL 注释；`poc/`、Markdown、JSON、XML、Xcode 生成的工程文件和 Flutter 每次构建都会重新生成的插件注册文件（`generated_plugin_registrant.*`、`GeneratedPluginRegistrant.swift`）不查。后续再加入：Rust 与 Dart 的 lint 规则、依赖漏洞与许可证检查、100% 覆盖率。
- **同一个 PR 只跑最新提交。** CI 和 Client 按 PR 分组，有新推送时自动取消旧的一轮；推送到 `main` 和手动触发每轮独立。
- **本地 CI 只跑受影响的检查。** `tools/local-ci.sh` 不带参数时与 `origin/main` 比较（含未提交的改动），按下表选择，规则写在脚本开头的注释里（2026-12-29 定）：
  - `docs/` 下的文件和仓库根目录的 `.md`：不跑。子目录里的 `.md` 算所在 crate 的改动（可能被代码引用，例如模拟器驱动的 `README.md`）。
  - Rust 工作区成员目录：fmt，以及改动的 crate 和依赖它的 crate 的 clippy、测试。集成测试 crate `tests/` 会启动各个驱动和插件进程，Rust 有改动就一起跑。
  - `dotnet/`：.NET 构建和测试，加上加载 C# 宿主的 `drivers/host`、`tests` 的测试。`processors/`：处理器的构建和检查，加上 `tests` 的测试。
  - `xtask/` 或 `client/`：打包与冒烟；`client/` 再加客户端全部检查。`tools/soak/`：soak 脚本测试。`tools/field/`（现场测试脚本）：shellcheck、Python 单元测试和自测（`selftest.sh`，用假的 `systemctl`、`octavia`、`ssh`、`claude` 等在临时目录里跑一遍每个脚本）。`.github/`：actionlint。
  - `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`proto/`、`wit/`、`mise.toml` 和其他没归类的文件：全部检查。
  - `--all` 强制全部检查，`--plan` 只打印会跑什么。
- **自托管机器控制磁盘。** 工作目录在两次运行之间保留，`target/` 会一直增长。作业开始时检查剩余空间，低于 15 GB 先清 `target/`。
- **浸泡期间停掉 runner。** 如果某台机器同时用来做阶段 1 的 72 小时浸泡，浸泡期间先停掉它的 runner 服务，避免手动触发的任务干扰测试结果。

## 3. 机器准备清单

### 3.1 Ubuntu（x86_64）

只需要用 apt 装一次系统级依赖（runner 用户执行，需要 sudo），之后 CI 不再用 sudo：

```bash
sudo apt-get update && sudo apt-get install -y build-essential git curl unzip clang pkg-config libgtk-3-dev libsecret-1-dev xvfb xauth dbus-x11 gnome-keyring mosquitto socat musl-tools && sudo systemctl disable --now mosquitto
```

- 关掉系统自带的 Mosquitto 服务，测试会自己起 broker。
- rustup、CMake、Ninja、Java、.NET、Flutter、Node、Android SDK、`gh`、`jq` 都不用手工装：CI 第一次运行时自动装到 runner 用户目录。
- Playwright 的 Chromium 由 CI 自动下载（不带系统依赖）。如果 Playwright 报缺系统库，在 `client/e2e` 里执行一次 `npx playwright install-deps chromium`（需要 sudo）。
- Android SDK 不用手工装：Android 构建作业自己装，见 3.3。
- 剩余磁盘建议 100 GB 以上。

### 3.2 Mac（Apple 芯片）

- 安装 Xcode（App Store），然后执行：

```bash
sudo xcode-select -s /Applications/Xcode.app && sudo xcodebuild -runFirstLaunch
```

- 安装 Homebrew 后执行：

```bash
brew install cocoapods
```

- Flutter 由 CI 通过 mise 自动安装；Mac 上的作业不编译 Rust，不需要 rustup。

- **磁盘：** 每次 Flutter + Xcode 构建要占几 GB。如果这台 Mac 剩余空间不到 60 GB，Mac 上的作业就只在手动触发时运行。
- **休眠：** runner 跑作业时 Mac 不能休眠，接电源时在「系统设置 → 电池」里关掉自动睡眠。

### 3.3 Ubuntu 上的 Android SDK（构建 APK）

不用手工安装。CI 的 `Build apk --debug` 作业自己装好 Android SDK（2026-12-29 定）：

1. 命令行工具（`sdkmanager`）由 mise 的 `android-sdk` 安装，装在 runner 用户的家目录，不需要 sudo。
2. SDK 组件由 `sdkmanager` 装进同一个 SDK，并自动接受许可协议：`platform-tools`、`platforms;android-36`、`build-tools;36.0.0`、`ndk;28.2.13676358`。版本按 Flutter 3.50.4 的默认值（compileSdk / targetSdk 36，NDK 28.2.13676358），写在 `.github/workflows/client.yml` 这一步的 `env` 里。已经装过的组件会跳过，第二次起这一步只要几秒。
3. `sdkmanager` 和 Gradle 是 Java 程序，不读 `HTTPS_PROXY`。作业从 runner 的 `HTTPS_PROXY`（3.1 里配置的代理）算出主机和端口，通过 `JAVA_TOOL_OPTIONS` 传给它们，不用改 `~/.gradle/gradle.properties`。
4. Java 17 照旧来自 `mise.toml`。

第一次运行要下载约 3 GB（主要是 NDK），之后走本机缓存。SDK 和 Gradle 缓存合计约 6 GB，算在 3.1 建议的剩余磁盘里。

**`android-sdk` 为什么不写进 `mise.toml`：** mise 装了它之后，会在仓库目录里把 `ANDROID_HOME` 指向自己的 SDK。开发者本机如果已经用 Android Studio 装了 SDK，进到仓库目录后就会被换成一个只有命令行工具、没接受过许可的 SDK，本地构建反而失败。所以它只在 CI 这一步里安装。

如果 runner 的 `.env` 里以前按旧步骤设过 `ANDROID_HOME`，可以删掉：作业会用 mise 装的 SDK 覆盖它。

这一步只构建 APK，不在 Android 上运行测试。在模拟器上跑测试还需要 KVM 和模拟器镜像，等 E 组需要验证 Android 上的行为时再加，做成只能手动触发的 workflow。
