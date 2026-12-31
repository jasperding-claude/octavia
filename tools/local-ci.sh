#!/usr/bin/env bash
# 本地 CI：推送前在本机（Linux x86_64）跑与 .github/workflows/ci.yml、client.yml 相同的检查，
# 按改动范围选择，反馈比 PR 上的 CI 快。合并以 PR 上的 CI 为准（docs/ci-self-hosted.md）。
#
# 用法（在仓库根目录）：
#   mise run local-ci             # 按改动只跑受影响的检查（与 origin/main 比较，含未提交的改动）
#   tools/local-ci.sh --all       # 全部检查
#   tools/local-ci.sh --plan      # 只打印按改动会跑哪些检查，不执行
#
# 按改动选择（规则见 docs/ci-self-hosted.md 第 2 节）：
#   docs/、仓库根目录的 .md            不跑
#   .github/                          actionlint
#   tools/local-ci.sh                 本脚本的语法检查
#   dotnet/                           .NET 构建、测试，以及加载 C# 宿主的 drivers/host、tests 的 Rust 测试
#   processors/                       Wasm 处理器的构建、fmt、clippy、测试，以及 tests 的 Rust 测试
#   tools/soak/                       soak 报告脚本测试
#   tools/field/                      现场测试脚本：自测（假命令）、Python 单元测试、shellcheck
#   Rust 工作区成员目录                fmt；改动的 crate 及依赖它的 crate 的 clippy、测试；
#                                     集成测试 crate（tests/）会启动各个驱动和插件进程，Rust 有改动就一起跑
#   xtask/                            另加打包与冒烟
#   client/                           客户端全部检查（桌面集成测试要用引擎安装包，先打包）
#   Cargo.toml、Cargo.lock、rust-toolchain.toml、proto/、wit/、mise.toml，以及上面都不匹配的文件
#                                     全部检查
# 系统依赖（cc、clang、pkg-config、mosquitto、socat、xvfb-run、dbus-run-session、
# gnome-keyring-daemon）按 docs/ci-self-hosted.md 第 3 节装好；其余工具来自 mise.toml 和 rust-toolchain.toml。
set -uo pipefail

cd "$(git rev-parse --show-toplevel)" || exit 1
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/usr/sbin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_PROFILE_TEST_DEBUG=line-tables-only
export USER="${USER:-$(id -un)}"

mode="${1:-auto}"
case "$mode" in auto|--plan|--all) ;; *) echo "未知参数：$mode（可用 --all、--plan）"; exit 2 ;; esac

full=false selfcheck=false field=false actionlint=false dotnet=false processors=false soak=false package=false client=false
rust_all=false
rust_pkgs=()   # 受影响的 Rust 包名（不含反向依赖，后面再补）

members=$(sed -n '/^members *= *\[/,/^\]/p' Cargo.toml | grep -oE '"[^"]+"' | tr -d '"')

if [ "$mode" = --all ]; then
  full=true
else
  # LOCAL_CI_FILES（每行一个路径）可以代替 git diff，用来检查选择规则本身
  if [ -n "${LOCAL_CI_FILES:-}" ]; then
    files=$LOCAL_CI_FILES
  else
    git fetch -q origin main || { echo "无法获取 origin/main"; exit 1; }
    files=$( { git diff --name-only origin/main...HEAD; git diff --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u)
  fi
  if [ -z "$files" ]; then
    echo "与 origin/main 相比没有改动，不需要跑。"
    exit 0
  fi
  while IFS= read -r f; do
    case "$f" in
      docs/*|[!/]*.md) [[ "$f" == */* && "$f" != docs/* ]] || continue ;;
    esac
    case "$f" in
      .github/*) actionlint=true; continue ;;
      # 本脚本自己：不影响产品代码，只做语法检查（用 --plan 和 LOCAL_CI_FILES 人工核对选择规则）
      tools/local-ci.sh) selfcheck=true; continue ;;
      # C# 驱动宿主和 Wasm 处理器由 Rust 侧的集成测试加载，一起跑 drivers/host 和 tests 的测试
      dotnet/*) dotnet=true; rust_pkgs+=(drivers/host tests); continue ;;
      processors/*) processors=true; rust_pkgs+=(tests); continue ;;
      tools/soak/*) soak=true; continue ;;
      tools/field/*) field=true; continue ;;
      client/*) client=true; package=true; continue ;;
      Cargo.toml|Cargo.lock|rust-toolchain.toml|proto/*|wit/*|mise.toml) full=true; continue ;;
    esac
    matched=false
    for m in $members; do
      if [[ "$f" == "$m"/* ]]; then
        matched=true
        rust_pkgs+=("$m")
        [ "$m" = xtask ] && package=true
        break
      fi
    done
    $matched || { echo "未归类的改动 $f，跑全部检查。"; full=true; }
  done <<<"$files"
fi

if $full; then
  actionlint=true dotnet=true processors=true soak=true field=true package=true client=true rust_all=true
fi

mise install -q || exit 1
eval "$(mise env -s bash)"
DOTNET_ROOT="$(mise where dotnet)"
export DOTNET_ROOT

# 受影响的 Rust 包：改动所在的包，加上（传递地）依赖它们的工作区包，再加集成测试包 octavia-tests。
pkg_args=()
if ! $rust_all && [ ${#rust_pkgs[@]} -gt 0 ]; then
  mapfile -t pkg_names < <(printf '%s\n' "${rust_pkgs[@]}" | sort -u | python3 -I -c '
import json, subprocess, sys, os
dirs = {os.path.realpath(d.strip()) for d in sys.stdin if d.strip()}
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"]))
pkgs = {p["name"]: p for p in meta["packages"]}
by_dir = {os.path.dirname(os.path.realpath(p["manifest_path"])): p["name"] for p in pkgs.values()}
hit = {by_dir[d] for d in dirs if d in by_dir}
# 反向依赖闭包：只看工作区内的 path 依赖
users = {}
for p in pkgs.values():
    for dep in p["dependencies"]:
        if dep.get("path") and dep["name"] in pkgs:
            users.setdefault(dep["name"], set()).add(p["name"])
todo = list(hit)
while todo:
    for u in users.get(todo.pop(), ()):
        if u not in hit:
            hit.add(u); todo.append(u)
hit.add("octavia-tests")
print("\n".join(sorted(hit)))
')
  for p in "${pkg_names[@]}"; do pkg_args+=(-p "$p"); done
fi
rust=false
{ $rust_all || [ ${#pkg_args[@]} -gt 0 ]; } && rust=true

echo "范围："
$full && echo "  全部检查"
$rust_all && echo "  Rust：整个工作区"
! $rust_all && [ ${#pkg_args[@]} -gt 0 ] && echo "  Rust：${pkg_names[*]}"
$dotnet && echo "  .NET"
$processors && echo "  Wasm 处理器"
$soak && echo "  soak 脚本"
$package && echo "  打包与冒烟"
$client && echo "  客户端"
$actionlint && echo "  actionlint"
$selfcheck && echo "  local-ci.sh 语法检查"
$field && echo "  现场测试脚本"
if ! $field && ! $selfcheck && ! $rust && ! $dotnet && ! $processors && ! $soak && ! $package && ! $client && ! $actionlint; then
  echo "  无（只改了文档）"
  exit 0
fi
[ "$mode" = --plan ] && exit 0

missing=()
for c in cc clang pkg-config mosquitto socat xvfb-run dbus-run-session gnome-keyring-daemon; do
  command -v "$c" >/dev/null || missing+=("$c")
done
if [ ${#missing[@]} -gt 0 ]; then
  echo "缺少系统依赖：${missing[*]}（见 docs/ci-self-hosted.md 第 3 节）"
  exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
results=()

summary() {
  echo
  echo "========== 本地 CI 汇总 =========="
  printf '%s\n' "${results[@]}"
}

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

$selfcheck && step "local-ci.sh syntax" bash -n tools/local-ci.sh
if $field; then
  step "field scripts: shellcheck" bash -c 'shellcheck -x -S warning tools/field/*.sh'
  step "field scripts: python unit tests" python3 -W error -m unittest discover -s tools/field -p "test_*.py"
  step "field scripts: selftest" bash tools/field/selftest.sh
fi
$actionlint && step "actionlint" actionlint

if $dotnet; then
  step "dotnet build" dotnet build dotnet/dotnet.slnx -warnaserror
  step "dotnet test" dotnet test dotnet/dotnet.slnx --no-build
fi

# 先构建处理器：Rust 侧的集成测试会加载它们（与 CI 的顺序一致）
if $processors; then
  step "processors build (wasm32-wasip2)" cargo build --workspace --release --target wasm32-wasip2 --manifest-path processors/Cargo.toml
  step "processors fmt" cargo fmt --all --check --manifest-path processors/Cargo.toml
  step "processors clippy" cargo clippy --workspace --target wasm32-wasip2 --manifest-path processors/Cargo.toml -- -D warnings
  step "processors test" cargo test --workspace --manifest-path processors/Cargo.toml
fi

if $rust; then
  sel=(--workspace)
  $rust_all || sel=("${pkg_args[@]}")
  # 与 CI 一致：C# 驱动宿主按框架依赖方式发布给 M8 测试用（增量构建只要几秒）
  step "dotnet publish (driver host for tests)" dotnet publish dotnet/DriverHost -c Release -r linux-x64 --self-contained false -p:PublishReadyToRun=true -o "$work/dotnet-host"
  step "cargo fmt" cargo fmt --all --check
  step "cargo clippy" cargo clippy "${sel[@]}" --all-targets -- -D warnings
  step "open62541 fixture" bash drivers/opcua/eval/build.sh
  export OCTAVIA_TEST_OPEN62541="$PWD/target/opcua-eval/server"
  # 集成测试会启动驱动和插件进程，先把所有二进制构建到最新
  step "cargo build (binaries)" cargo build --workspace --bins
  step "cargo test" env OCTAVIA_DOTNET_HOST_DIR="$work/dotnet-host" cargo test "${sel[@]}"
fi


$soak && step "soak tooling" python3 -W error -m unittest discover -s tools/soak

if $package; then
  step "package" cargo xtask package --target x86_64-unknown-linux-gnu
  step "smoke" bash -c 'cargo xtask smoke "$(find target/package -maxdepth 1 -type f -name "*-x86_64-unknown-linux-gnu.*" | head -n 1)"'
fi

if $client; then
  OCTAVIA_PACKAGE_DIR="$(find "$PWD/target/package" -maxdepth 1 -type d -name 'octavia-*-x86_64-unknown-linux-gnu' | head -n 1)"
  export OCTAVIA_PACKAGE_DIR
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
