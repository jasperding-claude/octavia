# CI 自托管 runner

2026-12-28 起，CI 改用两台自托管 runner。原因：GitHub 托管 runner 因账单问题无法启动；私有仓库使用自托管 runner 不消耗 Actions 分钟数。

**2026-12-29 起 GitHub 上不再自动跑 CI。** Ubuntu runner 掉线时 PR 会一直排队，所以改为：开 PR 前在本地跑 `mise run local-ci`（`tools/local-ci.sh`，按改动范围执行与 CI 相同的检查），通过后再推送；auto-merge 不等检查，直接按顺序合并带标签、无冲突的 PR。CI、Client workflow 只保留手动触发，用来在下面两台 runner 上复查本地做不了的项目（macOS、iOS、Android 构建，C3 帧耗时）。

## 1. runner 与分工

| runner | 标签 | 跑什么 |
| --- | --- | --- |
| `jiebing-ubuntu-01`（x86_64 Ubuntu） | `self-hosted, Linux, X64, octavia` | 手动触发时：CI 的 Linux 构建与全部测试、Linux x64 打包冒烟；客户端的 Linux / Web / Playwright / 真实引擎集成测试、Android 构建；长测 |
| `MacBook-Pro`（Apple 芯片 macOS） | `self-hosted, macOS, ARM64, octavia` | 手动触发时：客户端的 macOS、iOS 构建；C3 帧耗时（有 GPU，见阶段 2 验收文档第 2 节） |

auto-merge 用 `[self-hosted, octavia]`，两台哪台在线就由哪台执行。

workflow 里一律用完整标签选择 runner，例如 `runs-on: [self-hosted, Linux, X64, octavia]`。

**长测（手动触发）。** `.github/workflows/long-tests.yml` 只能手动触发（Actions 页面 → Long tests → Run workflow），在 Ubuntu runner 上用 release 构建跑全部 `#[ignore]` 长测（M3-09、M3-01、M4-08、M6-01、M6-03、M6-06、M6-08、M8-01、M8-08、M8-15、M9-04、M10-06），默认参数下约 4 小时 20 分钟。可以只选部分用例、改时长；跑完在运行页面生成汇总表并上传日志。跑长测时 runner 被占用，其他 CI 会排队。

**Windows 暂时没有 runner。** GitHub 托管 runner 因账单问题起不来，所以 Windows 检查（CI 的 `check (windows)`）和 Windows 构建（Client 的 `Build windows`）只在手动触发并勾选 `windows` 时运行（2026-12-29 定）。

## 2. 规则

- **不在自托管机器上做破坏性清理。** 托管 runner 上为了腾空间删除 `/usr/share/dotnet` 等目录的步骤，只在 `runner.environment == 'github-hosted'` 时执行。
- **不在 workflow 里 `sudo apt-get install`。** 自托管机器上的系统依赖按第 3 节预先装好；workflow 只检查是否齐全，缺了就报出缺哪个，直接失败。
- **工具链版本跟仓库走。** Rust 由 mise 按 `rust-toolchain.toml` 安装（`mise.toml` 里设了 `idiomatic_version_file_enable_tools = ["rust"]`），没有 rustup 时 mise 先装到 runner 用户目录（不用 sudo，2026-12-29 起；之前是 CI 单独安装 rustup）；.NET、Python、Node、Flutter、CMake、Ninja、Java 由 mise 按 `mise.toml` 安装（`jdx/mise-action`）。`gh`、`jq`、`actionlint` 也写在 `mise.toml` 里供本地使用；auto-merge 不检出仓库代码，读不到 `mise.toml`，所以它用的 `gh`、`jq` 版本另写在 workflow 里，两处要保持一致。Android 构建用的 Android SDK 也由 mise 安装，版本写在 workflow 里，Android SDK 不进 `mise.toml` 的原因见 3.3。两台机器不手工固定版本（2026-12-29 定）。
- **系统包只装一次。** 编译器、系统库的开发包、Xvfb、密钥环、Mosquitto、socat、musl-tools 这类和操作系统绑定的依赖 mise 管不了，按第 3 节用系统包管理器装一次（2026-12-28 定）。
- **本地 CI 只跑受影响的检查。** `tools/local-ci.sh` 不带参数时与 `origin/main` 比较（含未提交的改动），按下表选择，规则写在脚本开头的注释里（2026-12-29 定）：
  - `docs/` 下的文件和仓库根目录的 `.md`：不跑。子目录里的 `.md` 算所在 crate 的改动（可能被代码引用，例如模拟器驱动的 `README.md`）。
  - Rust 工作区成员目录：fmt，以及改动的 crate 和依赖它的 crate 的 clippy、测试。集成测试 crate `tests/` 会启动各个驱动和插件进程，Rust 有改动就一起跑。
  - `dotnet/`：.NET 构建和测试，加上加载 C# 宿主的 `drivers/host`、`tests` 的测试。`processors/`：处理器的构建和检查，加上 `tests` 的测试。
  - `xtask/` 或 `client/`：打包与冒烟；`client/` 再加客户端全部检查。`tools/soak/`：soak 脚本测试。`tools/field/`（现场测试脚本）：shellcheck、Python 单元测试和自测（`selftest.sh`，用假的 `systemctl`、`octavia`、`ssh`、`claude` 等在临时目录里跑一遍每个脚本）。`.github/`：actionlint。
  - `Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`proto/`、`wit/`、`mise.toml` 和其他没归类的文件：全部检查。
  - `--all` 强制全部检查，`--plan` 只打印会跑什么。合并较大的改动或发版前建议跑一次 `--all`。
- **控制磁盘。** 工作目录在两次运行之间保留，`target/` 会一直增长。每次作业开始时检查剩余空间，低于 15 GB 先清 `target/`；作业结束打印磁盘用量。
- **浸泡期间停掉 runner。** 如果某台机器同时用来做阶段 1 的 72 小时浸泡，浸泡期间先停掉它的 runner 服务，避免 CI 干扰测试结果。
- **只跑本仓库的代码。** 仓库是私有的，PR 只能来自有权限的协作者；不要把仓库改成公开，否则任何人提的 PR 都能在这两台机器上执行代码。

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
