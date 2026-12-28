# CI 自托管 runner

2026-12-28 起，CI 改用两台自托管 runner。原因：GitHub 托管 runner 因账单问题无法启动；私有仓库使用自托管 runner 不消耗 Actions 分钟数。

## 1. runner 与分工

| runner | 标签 | 跑什么 |
| --- | --- | --- |
| `jiebing-ubuntu-01`（x86_64 Ubuntu） | `self-hosted, Linux, X64, octavia` | CI 的 Linux 构建与全部测试、Linux x64 打包冒烟；客户端的 Linux / Web / Playwright / 真实引擎集成测试、Android 构建；auto-merge |
| `MacBook-Pro`（Apple 芯片 macOS） | `self-hosted, macOS, ARM64, octavia` | 客户端的 macOS、iOS 构建；C3 帧耗时（有 GPU，见阶段 2 验收文档第 2 节） |

workflow 里一律用完整标签选择 runner，例如 `runs-on: [self-hosted, Linux, X64, octavia]`。

**Windows 暂时没有 runner。** Windows 构建与测试只在推送到 `main` 和手动触发时排到 GitHub 托管的 `windows-latest`，不作为 PR 的必需检查；跑不起来不会挡住自动合并（未运行的作业算作跳过）。账单恢复或加了 Windows runner 后，再改回 PR 必需检查。

## 2. 规则

- **不在自托管机器上做破坏性清理。** 托管 runner 上为了腾空间删除 `/usr/share/dotnet` 等目录的步骤，只在 `runner.environment == 'github-hosted'` 时执行。
- **不在 workflow 里 `sudo apt-get install`。** 自托管机器上的系统依赖按第 3 节预先装好；workflow 只检查是否齐全，缺了就报出缺哪个，直接失败。
- **工具链版本跟仓库走。** Rust 由 rustup 按 `rust-toolchain.toml` 安装；.NET、Python、Node、Flutter 由 mise 按 `mise.toml` 安装（`jdx/mise-action`），两台机器不手工固定版本。
- **控制磁盘。** 工作目录在两次运行之间保留，`target/` 会一直增长。每次作业开始时检查剩余空间，低于 15 GB 先清 `target/`；作业结束打印磁盘用量。
- **浸泡期间停掉 runner。** 如果某台机器同时用来做阶段 1 的 72 小时浸泡，浸泡期间先停掉它的 runner 服务，避免 CI 干扰测试结果。
- **只跑本仓库的代码。** 仓库是私有的，PR 只能来自有权限的协作者；不要把仓库改成公开，否则任何人提的 PR 都能在这两台机器上执行代码。

## 3. 机器准备清单

### 3.1 Ubuntu（x86_64）

runner 用户需要能执行下面的命令一次装好（之后 CI 不再用 sudo）：

```bash
sudo apt-get update && sudo apt-get install -y build-essential git curl unzip clang cmake ninja-build pkg-config libgtk-3-dev libsecret-1-dev xvfb xauth dbus-x11 gnome-keyring mosquitto socat musl-tools openjdk-17-jdk
```

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
```

- Mosquitto 装好后关掉系统自带的服务，测试会自己起 broker：`sudo systemctl disable --now mosquitto`。
- Playwright 用的浏览器：在 `client/e2e` 里执行一次 `npx playwright install --with-deps chromium`（这一步需要 sudo）。
- Android 构建需要 Android SDK（命令行工具即可），装好后在 runner 的 `.env` 里设置 `ANDROID_HOME`，并接受许可：`yes | sdkmanager --licenses`。不做 Android 构建可以先跳过，Android 作业会失败但不影响 PR。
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

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none
```

- **磁盘：** 每次 Flutter + Xcode 构建要占几 GB。如果这台 Mac 剩余空间不到 60 GB，Mac 上的作业就只在手动触发时运行。
- **休眠：** runner 跑作业时 Mac 不能休眠，接电源时在「系统设置 → 电池」里关掉自动睡眠。
