#!/usr/bin/env bash
usage() {
  cat <<'EOF'
Mac 本地验证（CI 上不再跑 macOS、iOS 和 GPU 帧耗时）。在你的 Mac 上、仓库里运行。
  mac.sh [--env 文件] [--skip-ios] [--skip-perf]
依次：用 mise 装好 Flutter，构建 macOS 客户端，构建 iOS 客户端（不签名），
在 macOS 上用 GPU 跑 C3 帧耗时测试（profile 模式，约 5 分钟，期间不要操作这台 Mac 的界面）。
结果写进 logs/mac-<主机名>-<时间>.log，构建产物结束时删除。
不需要 field.env，没有时用空配置。
EOF
}
FIELD_ENV="${FIELD_ENV:-$(dirname "$0")/field.env}"
EMPTY_ENV=""
if [ ! -f "$FIELD_ENV" ]; then
  EMPTY_ENV="$(mktemp "${TMPDIR:-/tmp}/octavia-field-mac-env.XXXXXX")"
  FIELD_ENV="$EMPTY_ENV"
  export FIELD_ENV
fi
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_init mac "$@"
[ -n "$EMPTY_ENV" ] && on_cleanup "rm -f '$EMPTY_ENV'"

IOS=1
PERF=1
for a in "${FIELD_ARGS[@]}"; do
  case "$a" in
    --skip-ios) IOS=0 ;;
    --skip-perf) PERF=0 ;;
    *) die "未知参数：$a" ;;
  esac
done
[ "$(uname -s)" = Darwin ] || die "mac.sh 要在 macOS 上运行"
REPO="${FIELD_REPO:-$(cd "$FIELD_DIR/../.." && pwd)}"
APP="$REPO/client/app"
[ -d "$APP" ] || die "找不到 $APP，要在仓库里运行"
command -v mise >/dev/null || die "找不到 mise：先按 docs/phase1-design.md 第 2 节安装"
note "仓库：$REPO（commit $(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo unknown)，分支 $(git -C "$REPO" branch --show-current 2>/dev/null)）"
note "Xcode：$(xcodebuild -version 2>/dev/null | head -n 1 || echo 未安装)"

on_cleanup "rm -rf '$APP/build'"
in_app() { (cd "$APP" && mise exec -- "$@"); }

step "mise install flutter" bash -c "cd '$REPO' && mise install flutter" || die "装 Flutter 失败"
step "flutter pub get" in_app flutter pub get || die "flutter pub get 失败"
check "构建 macOS 客户端" step "flutter build macos" in_app flutter build macos
if [ "$IOS" = 1 ]; then
  check "构建 iOS 客户端（不签名）" step "flutter build ios --no-codesign" in_app flutter build ios --no-codesign
else
  note "跳过 iOS 构建（--skip-ios）"
fi
if [ "$PERF" = 1 ]; then
  perf="$FIELD_WORK/perf.log"
  if step "C3 frame times (profile, GPU)" bash -c "cd '$APP' && mise exec -- flutter drive --profile -d macos --driver=test_driver/integration_test.dart --target=integration_test/performance_test.dart 2>&1 | tee '$perf'; exit \${PIPESTATUS[0]}"; then
    record PASS "C3 帧耗时测试（macOS GPU）"
  else
    record FAIL "C3 帧耗时测试（macOS GPU）"
  fi
  say ""
  say "---- C3 帧耗时摘要"
  grep -iE "p95|frames|build|raster|total" "$perf" || say "没有找到帧耗时行"
else
  note "跳过帧耗时测试（--skip-perf）"
fi
field_finish
