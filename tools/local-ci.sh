#!/usr/bin/env bash
# 本地 CI：开 PR 前在本机（Linux x86_64）跑与 .github/workflows/ci.yml、client.yml 相同的检查。
# GitHub 上不再自动跑 CI（2026-12-29 定，见 docs/ci-self-hosted.md 第 2 节），PR 全靠这里把关。
#
# 用法（在仓库根目录）：
#   mise run local-ci             # 按改动自动选择范围（与 origin/main 比较）
#   tools/local-ci.sh --all       # 引擎 + 客户端全部跑
#   tools/local-ci.sh --engine    # 只跑引擎（Rust、.NET、Wasm 处理器、打包冒烟）
#   tools/local-ci.sh --client    # 只跑客户端（Dart 包、Flutter、桌面集成测试、Web、Playwright）
#
# 自动范围：只改了 docs/ 或仓库根目录的 .md 时什么都不跑；改了 client/ 时加跑客户端；
# 其余改动跑引擎。客户端的桌面集成测试要用引擎安装包，所以跑客户端时也会先打包。
# 系统依赖（cc、clang、pkg-config、mosquitto、socat、xvfb-run、dbus-run-session、
# gnome-keyring-daemon）按 docs/ci-self-hosted.md 第 3 节装好；其余工具来自 mise.toml 和 rust-toolchain.toml。
set -uo pipefail

cd "$(git rev-parse --show-toplevel)"
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/usr/sbin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only
export USER="${USER:-$(id -un)}"

mode="${1:-auto}"
engine=false
client=false
case "$mode" in
  --all) engine=true; client=true ;;
  --engine) engine=true ;;
  --client) client=true ;;
  auto)
    git fetch -q origin main || { echo "无法获取 origin/main"; exit 1; }
    # 已提交的改动加上工作区里未提交的改动
    files=$( { git diff --name-only origin/main...HEAD; git diff --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u)
    if [ -z "$files" ]; then
      echo "与 origin/main 相比没有改动，不需要跑。"
      exit 0
    fi
    if ! grep -qvE '^(docs/|[^/]+\.md$)' <<<"$files"; then
      echo "只改了文档，不需要跑构建和测试。"
      exit 0
    fi
    grep -qE '^(client/|\.github/workflows/client\.yml$)' <<<"$files" && client=true
    grep -qvE '^(docs/|[^/]+\.md$|client/)' <<<"$files" && engine=true
    ;;
  *) echo "未知参数：$mode（可用 --all、--engine、--client）"; exit 2 ;;
esac
echo "范围：引擎=$engine 客户端=$client"

missing=()
for c in cc clang pkg-config mosquitto socat xvfb-run dbus-run-session gnome-keyring-daemon mise; do
  command -v "$c" >/dev/null || missing+=("$c")
done
if [ ${#missing[@]} -gt 0 ]; then
  echo "缺少系统依赖：${missing[*]}（见 docs/ci-self-hosted.md 第 3 节）"
  exit 1
fi
mise install -q || exit 1
eval "$(mise env -s bash)"
export DOTNET_ROOT="$(mise where dotnet)"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
results=()

# 运行一步；失败时打印汇总并退出。剩余空间不足 10 GB 时先报警，不自动删文件。
step() {
  local name="$1"; shift
  local avail start
  avail=$(df -BG --output=avail . | tail -1 | tr -dc 0-9)
  [ "$avail" -lt 10 ] && echo "警告：剩余空间只有 ${avail} GB，可以先删除 target/release 等不用的构建输出"
  start=$(date +%s)
  echo "=== $name"
  if "$@"; then
    results+=("通过  $name  $(( $(date +%s) - start ))s")
  else
    results+=("失败  $name")
    summary
    exit 1
  fi
}

summary() {
  echo
  echo "========== 本地 CI 汇总 =========="
  printf '%s\n' "${results[@]}"
}

if $engine; then
  # 与 ci.yml 的 check (linux) 一致
  step "dotnet build" dotnet build dotnet/dotnet.slnx -warnaserror
  step "dotnet test" dotnet test dotnet/dotnet.slnx --no-build
  step "dotnet publish" dotnet publish dotnet/DriverHost -c Release -r linux-x64 --self-contained false -p:PublishReadyToRun=true -o "$work/dotnet-host"
  step "cargo fmt" cargo fmt --all --check
  step "cargo build" cargo build --workspace --all-targets
  step "cargo clippy" cargo clippy --workspace --all-targets -- -D warnings
  step "processors build (wasm32-wasip2)" cargo build --workspace --release --target wasm32-wasip2 --manifest-path processors/Cargo.toml
  step "open62541 fixture" bash drivers/opcua/eval/build.sh
  export OCTAVIA_TEST_OPEN62541="$PWD/target/opcua-eval/server"
  step "cargo test" env OCTAVIA_DOTNET_HOST_DIR="$work/dotnet-host" cargo test --workspace
  step "processors fmt" cargo fmt --all --check --manifest-path processors/Cargo.toml
  step "processors clippy" cargo clippy --workspace --target wasm32-wasip2 --manifest-path processors/Cargo.toml -- -D warnings
  step "processors test" cargo test --workspace --manifest-path processors/Cargo.toml
  step "soak tooling" python3 -W error -m unittest discover -s tools/soak
fi

if $engine || $client; then
  # 与 ci.yml 的 Linux x64 package smoke 一致；客户端集成测试也用这个安装包
  step "package" cargo xtask package --target x86_64-unknown-linux-gnu
  step "smoke" bash -c 'cargo xtask smoke "$(find target/package -maxdepth 1 -type f -name "*-x86_64-unknown-linux-gnu.*" | head -n 1)"'
fi

if $client; then
  # 与 client.yml 的 linux 作业一致
  export OCTAVIA_PACKAGE_DIR="$PWD/target/package/$(cd target/package && ls -d octavia-*-x86_64-unknown-linux-gnu | head -n 1)"
  step "dart package" bash -c 'cd client/packages/octavia_mcp && dart pub get && dart format --set-exit-if-changed . && dart analyze && dart test'
  step "flutter app" bash -c 'cd client/app && flutter pub get && flutter gen-l10n && dart format --set-exit-if-changed . && flutter analyze && flutter test'
  # 用临时密钥环，不碰本机用户自己的登录密钥环
  mkdir -p "$work/keyring/data" "$work/keyring/run"
  chmod 700 "$work/keyring/run"
  step "integration tests (Linux desktop)" bash -c 'cd client/app && export XDG_DATA_HOME="'"$work"'/keyring/data" XDG_RUNTIME_DIR="'"$work"'/keyring/run" && timeout 2400 xvfb-run -a dbus-run-session -- bash -c "printf ci | gnome-keyring-daemon --unlock --components=secrets >/dev/null; flutter test integration_test -d linux"'
  step "flutter build linux" bash -c 'cd client/app && flutter build linux'
  step "flutter build web" bash -c 'cd client/app && flutter build web --target lib/main_web.dart'
  # 已预装 Playwright 浏览器的环境（如 Claude 云容器的 /opt/pw-browsers）不再下载
  step "playwright" bash -c 'cd client/e2e && npm ci && { [ -d /opt/pw-browsers ] || npx playwright install chromium; } && npm test'
fi

summary
echo "全部通过。"
