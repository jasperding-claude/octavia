# CI 自托管 runner

2026-12-28 起，CI 改用两台自托管 runner。原因：GitHub 托管 runner 因账单问题无法启动；私有仓库使用自托管 runner 不消耗 Actions 分钟数。

## 1. runner 与分工

| runner | 标签 | 跑什么 |
| --- | --- | --- |
| `jiebing-ubuntu-01`（x86_64 Ubuntu） | `self-hosted, Linux, X64, octavia` | CI 的 Linux 构建与全部测试、Linux x64 打包冒烟；客户端的 Linux / Web / Playwright / 真实引擎集成测试、Android 构建；auto-merge |
| `MacBook-Pro`（Apple 芯片 macOS） | `self-hosted, macOS, ARM64, octavia` | 客户端的 macOS、iOS 构建；C3 帧耗时（有 GPU，见阶段 2 验收文档第 2 节） |

workflow 里一律用完整标签选择 runner，例如 `runs-on: [self-hosted, Linux, X64, octavia]`。

**长测（手动触发）。** `.github/workflows/long-tests.yml` 只能手动触发（Actions 页面 → Long tests → Run workflow），在 Ubuntu runner 上用 release 构建跑全部 `#[ignore]` 长测（M3-09、M3-01、M4-08、M6-01、M6-03、M6-06、M6-08、M8-01、M8-08、M8-15、M9-04、M10-06），默认参数下约 4 小时 20 分钟。可以只选部分用例、改时长；跑完在运行页面生成汇总表并上传日志。跑长测时 runner 被占用，其他 CI 会排队。

**Windows 暂时没有 runner。** GitHub 托管 runner 因账单问题起不来，所以 Windows 检查（CI 的 `check (windows)`）和 Windows 构建（Client 的 `Build windows`）暂时只在手动触发时运行：Actions 页面选 CI 或 Client，点 Run workflow。PR 和推送到 `main` 都不跑它们，Actions 页面不会再出现这两项的失败。账单恢复或加了 Windows runner 后，先改回推送到 `main` 时运行，跑通后再改为 PR 必需检查（2026-12-28 定）。

## 2. 规则

- **不在自托管机器上做破坏性清理。** 托管 runner 上为了腾空间删除 `/usr/share/dotnet` 等目录的步骤，只在 `runner.environment == 'github-hosted'` 时执行。
- **不在 workflow 里 `sudo apt-get install`。** 自托管机器上的系统依赖按第 3 节预先装好；workflow 只检查是否齐全，缺了就报出缺哪个，直接失败。
- **工具链版本跟仓库走。** Rust 由 rustup 按 `rust-toolchain.toml` 安装，机器上没有 rustup 时 CI 自动装到 runner 用户目录（不用 sudo）；.NET、Python、Node、Flutter、CMake、Ninja、Java 由 mise 按 `mise.toml` 安装（`jdx/mise-action`）。两台机器不手工固定版本。
- **系统包只装一次。** 编译器、系统库的开发包、Xvfb、密钥环、Mosquitto、socat、musl-tools 这类和操作系统绑定的依赖 mise 管不了，按第 3 节用系统包管理器装一次（2026-12-28 定）。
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
- rustup、CMake、Ninja、Java、.NET、Flutter、Node 都不用手工装：CI 第一次运行时自动装到 runner 用户目录。
- Playwright 的 Chromium 由 CI 自动下载（不带系统依赖）。如果 Playwright 报缺系统库，在 `client/e2e` 里执行一次 `npx playwright install-deps chromium`（需要 sudo）。
- Android 构建还需要 Android SDK（命令行工具即可），装好后在 runner 安装目录的 `.env` 里设置 `ANDROID_HOME`，并接受许可：`yes | sdkmanager --licenses`。不做 Android 构建可以先跳过，Android 作业只在推送到 main 时运行，失败不影响 PR。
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
