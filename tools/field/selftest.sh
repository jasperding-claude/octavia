#!/usr/bin/env bash
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
FILTER="${1:-}"
SANDBOX=$(mktemp -d "${TMPDIR:-/tmp}/field-selftest.XXXXXX")
PASSED=0
FAILED=0
FAILS=""

cleanup() {
  [ -f "$SANDBOX/state/pids" ] && xargs kill -9 <"$SANDBOX/state/pids" 2>/dev/null
  pkill -f "$SANDBOX" 2>/dev/null
  pkill -f "test/fakes/mcp_server.py" 2>/dev/null
  rm -rf "$SANDBOX"
}
trap cleanup EXIT

fresh() {
  [ -f "$SANDBOX/state/pids" ] && xargs kill -9 <"$SANDBOX/state/pids" 2>/dev/null
  pkill -f "$SANDBOX/soak" 2>/dev/null
  rm -rf "${SANDBOX:?}"/*
  mkdir -p "$SANDBOX"/{bin,state,systemd,fieldstate,usr-bin,mosquitto,logs,tmp,opt,home,soak-config}
  export FAKE_STATE="$SANDBOX/state"
  export FIELD_SYSTEMD_DIR="$SANDBOX/systemd" FIELD_STATE_ROOT="$SANDBOX/fieldstate"
  export FIELD_BIN_DIR="$SANDBOX/usr-bin" FIELD_MOSQUITTO_CONF_DIR="$SANDBOX/mosquitto"
  export FIELD_LOG_DIR="$SANDBOX/logs" FIELD_NONINTERACTIVE=1 TMPDIR="$SANDBOX/tmp"
  export SOAK_CONFIG_DIR="$SANDBOX/soak-config"
  unset FIELD_LOG FAKE_OFFLINE FAKE_VALUES FAKE_FAILURES FAKE_REBOOT_KILLS_PARENT
  export PATH="$HERE/test/fakes:$ORIG_PATH"
  mkdir -p "$SANDBOX/pkg/octavia-0.1.0/bin" "$SANDBOX/pkg/octavia-0.1.0/plugins/octavia.processor.scale/0.1.0"
  printf '#!/bin/sh\nexec "%s/test/fakes/octavia" "$@"\n' "$HERE" >"$SANDBOX/pkg/octavia-0.1.0/bin/octavia"
  chmod +x "$SANDBOX/pkg/octavia-0.1.0/bin/octavia"
  tar -czf "$SANDBOX/octavia.tar.gz" -C "$SANDBOX/pkg" octavia-0.1.0
  : >"$SANDBOX/ttyUSB0"
  ENV="$SANDBOX/field.env"
  cat >"$ENV" <<EOF
GATEWAY_SSH=fake-gateway
GATEWAY_DIR=$SANDBOX/gw
OCTAVIA_INSTALL_DIR=$SANDBOX/opt
OCTAVIA_DATA=$SANDBOX/data
OCTAVIA_PACKAGE=$SANDBOX/octavia.tar.gz
RTU_PORT=$SANDBOX/ttyUSB0
RTU_POINTS="meter01_v:30001:float32 meter01_i:30003:float32"
PLC_HOST=
PLC_POINTS=
OPCUA_ENDPOINT=
OPCUA_PASSWORD=very-secret
M8_DURATION=6s
MCP_LOCAL_PORT=$((20000 + RANDOM % 20000))
SIM_HOST=127.0.0.1
MQTT_HOST=127.0.0.1
SIM_SSH=fake-sim
MQTT_SSH=fake-sim
SIM_REPO_DIR=$SANDBOX/simrepo
SOAK_DURATION=36s
SOAK_DIR=$SANDBOX/soak
SOAK_P99_MS=60
EOF
}

latest_log() { ls -t "$SANDBOX"/logs/"$1"-*.log 2>/dev/null | head -n 1; }

t() {
  case "$1" in *"$FILTER"*) ;; *) return 0 ;; esac
  fresh
  local out="$SANDBOX/../selftest-$1.out"
  local rc
  ( set -e; "$2" ) >"$out" 2>&1
  rc=$?
  if [ "$rc" = 0 ]; then
    PASSED=$((PASSED + 1))
    echo "ok    $1"
  else
    FAILED=$((FAILED + 1))
    FAILS="$FAILS $1"
    echo "FAIL  $1"
    sed 's/^/      /' "$out" | tail -n 40
  fi
  rm -f "$out"
}

fail() { echo "assertion failed: $*" >&2; return 1; }
has() { grep -q -- "$2" "$1" || fail "$1 does not contain: $2"; }
hasnt() { ! grep -q -- "$2" "$1" || fail "$1 contains: $2"; }
state() { python3 -c "import json,sys; s=json.load(open('$FAKE_STATE/state.json')); print(eval(sys.argv[1]))" "$1"; }
run() {
  local rc=0
  bash "$HERE/$1" "${@:2}" </dev/null >"$SANDBOX/run.out" 2>&1 || rc=$?
  return "$rc"
}
install_engine() { run install.sh --env "$ENV" || fail "install.sh failed: $(tail -n 20 "$SANDBOX/run.out")"; }


test_missing_key() {
  sed -i 's/^OCTAVIA_PACKAGE=.*/OCTAVIA_PACKAGE=/' "$ENV"
  local rc=0
  run install.sh --env "$ENV" || rc=$?
  [ "$rc" = 1 ] || fail "rc $rc"
  has "$SANDBOX/run.out" "缺少： OCTAVIA_PACKAGE"
}

test_missing_env_file() {
  local rc=0
  run install.sh --env "$SANDBOX/nope.env" || rc=$?
  [ "$rc" = 1 ] || fail "rc $rc"
  has "$SANDBOX/run.out" "找不到配置文件"
}

test_install() {
  install_engine
  local log
  log=$(latest_log install)
  has "$log" "case: install"
  has "$log" "OPCUA_PASSWORD=\*\*\*\*\*\*"
  hasnt "$log" "very-secret"
  has "$log" "RESULT: PASS"
  has "$log" "把这个文件发给 Claude\|要发给 Claude 的文件"
  [ -L "$FIELD_BIN_DIR/octavia" ] || fail "CLI symlink missing"
  [ -z "$(ls "$TMPDIR")" ] || fail "temp files left: $(ls "$TMPDIR")"
}

test_m10_02_reboot_and_phase2() {
  install_engine
  run m10-02.sh --env "$ENV" --yes-reboot || fail "phase 1 rc $?"
  [ "$(state 's.get("rebooted", 0)')" = 1 ] || fail "no reboot"
  local unit="$FIELD_SYSTEMD_DIR/octavia-field-m10-02.service"
  [ -f "$unit" ] || fail "after-boot unit missing"
  local log
  log=$(sed -n 's/^Environment=FIELD_LOG=//p' "$unit")
  FIELD_LOG="$log" FIELD_ENV="$ENV" run m10-02.sh --phase2 || fail "phase 2 rc $?: $(tail -n 30 "$log")"
  has "$log" "\[PASS\] kill -9 后自动重启"
  has "$log" "继续：m10-02"
  has "$log" "配置历史没有丢失"
  has "$log" "RESULT: PASS"
  [ ! -e "$unit" ] || fail "after-boot unit not removed"
  [ ! -e "$FIELD_STATE_ROOT/m10-02" ] || fail "state not removed"
}

test_m10_02_no_reboot_noninteractive() {
  install_engine
  local rc=0
  run m10-02.sh --env "$ENV" || rc=$?
  [ "$rc" = 2 ] || fail "rc $rc (expected INCOMPLETE)"
  [ "$(state 's.get("rebooted", 0)')" = 0 ] || fail "rebooted without --yes-reboot"
  [ ! -e "$FIELD_STATE_ROOT/m10-02" ] || fail "state not removed"
}

test_m10_03_watchdog() {
  install_engine
  run m10-03.sh --env "$ENV" --stall-after 2 --cycles 2 || fail "rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  local log
  log=$(latest_log m10-03)
  has "$log" "\[PASS\] 第 1 次停住后被重启"
  has "$log" "\[PASS\] 第 2 次停住后被重启"
  has "$log" "RESULT: PASS"
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] || fail "override left behind"
}

test_m10_03_interrupted_cleans_up() {
  install_engine
  ( bash "$HERE/m10-03.sh" --env "$ENV" --stall-after 30 </dev/null >"$SANDBOX/run.out" 2>&1 & echo $! >"$SANDBOX/pid"; wait ) &
  local i=0
  while [ ! -e "$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] && [ $i -lt 50 ]; do /bin/sleep 0.1; i=$((i + 1)); done
  [ -e "$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] || fail "override never written"
  kill -TERM "$(cat "$SANDBOX/pid")"
  wait
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] || fail "override left after Ctrl-C"
  has "$SANDBOX/run.out" "\[cleanup\]"
}

test_m7_08() {
  install_engine
  run m7-08.sh --env "$ENV" || fail "rc $?: $(tail -n 40 "$SANDBOX/run.out")"
  local log
  log=$(latest_log m7-08)
  has "$log" "\[PASS\] 直接调用：工具列表完整"
  has "$log" "\[PASS\] 直接调用：config.apply 被拒绝"
  has "$log" "\[PASS\] Claude Code：config.apply 被权限拒绝"
  has "$log" "RESULT: PASS"
  hasnt "$log" "oct_fake_"
  [ "$(state '[t["revoked"] for n, t in s["tokens"].items() if n.startswith("octavia-field-")]')" = "[True]" ] || fail "token not revoked"
  ! pgrep -f "test/fakes/mcp_server.py" >/dev/null || fail "tunnel still running"
}

test_m8_04_rtu() {
  install_engine
  local rc=0
  run m8-04.sh --env "$ENV" || rc=$?
  local log
  log=$(latest_log m8-04)
  [ "$rc" = 2 ] || fail "rc $rc (expected INCOMPLETE: meter readings need a person): $(tail -n 30 "$log")"
  has "$log" "\[PASS\] rtu01 在线"
  has "$log" "\[PASS\] meter01_v 历史数据每秒一条、全部 Good"
  has "$log" "需人工核对"
  has "$log" "已回滚到测试前的配置版本 1"
  [ "$(state 's["groups"]["octavia"]')" = "['octavia', 'dialout']" ] || fail "dialout not added"
}

test_m8_04_failures() {
  install_engine
  export FAKE_FAILURES=3
  local rc=0
  run m8-04.sh --env "$ENV" || rc=$?
  [ "$rc" = 1 ] || fail "rc $rc"
  has "$(latest_log m8-04)" "\[FAIL\] rtu01 运行期间 failures 为 0"
}

start_modbus() {
  python3 "$HERE/test/fakes/modbus_server.py" "$SANDBOX/modbus.port" &
  local i=0
  while [ ! -s "$SANDBOX/modbus.port" ] && [ $i -lt 50 ]; do /bin/sleep 0.1; i=$((i + 1)); done
  sed -i "s/^PLC_HOST=.*/PLC_HOST=127.0.0.1/; s/^PLC_POINTS=.*/PLC_POINTS=\"plc_d0:40001:int16 plc_d2:40003:float32\"/" "$ENV"
  echo "PLC_PORT=$(cat "$SANDBOX/modbus.port")" >>"$ENV"
}

test_m8_10_plc_matches() {
  install_engine
  start_modbus
  export FAKE_VALUES="plc_d0=7 plc_d2=21.25"
  run m8-10.sh --env "$ENV" || fail "rc $?: $(tail -n 30 "$(latest_log m8-10)")"
  local log
  log=$(latest_log m8-10)
  has "$log" "\[PASS\] 抽查 1 plc_d2 — 引擎 21.25，独立读取 21.25"
  has "$log" "RESULT: PASS"
}

test_m8_10_plc_mismatch() {
  install_engine
  start_modbus
  export FAKE_VALUES="plc_d0=8 plc_d2=21.25"
  local rc=0
  run m8-10.sh --env "$ENV" || rc=$?
  [ "$rc" = 1 ] || fail "rc $rc"
  has "$(latest_log m8-10)" "\[FAIL\] 抽查 1 plc_d0"
}

test_m10_05_soak_with_reboot() {
  sed -i "s/^PLC_HOST=.*/PLC_HOST=127.0.0.1/; s/^PLC_POINTS=.*/PLC_POINTS=plc_d0:40001:int16/" "$ENV"
  cargo xtask soak-config --plc-host 127.0.0.1 --out "$SOAK_CONFIG_DIR/soak.yaml"
  cargo xtask soak-config --plc-host 127.0.0.1 --extra-device --out "$SOAK_CONFIG_DIR/soak-extra.yaml"
  run m10-05.sh start --env "$ENV" --yes || fail "start rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  [ -f "$FIELD_SYSTEMD_DIR/octavia-soak-driver.service" ] || fail "driver unit missing"
  run m10-05.sh status --env "$ENV" && has "$SANDBOX/run.out" "\[待做\] 第 6 小时 kill-modbus"
  export FAKE_REBOOT_KILLS_PARENT=1
  FIELD_ENV="$ENV" run m10-05.sh run || true
  [ "$(state 's.get("rebooted", 0)')" = 1 ] || fail "no reboot: $(tail -n 30 "$SANDBOX/run.out")"
  unset FAKE_REBOOT_KILLS_PARENT
  FIELD_ENV="$ENV" run m10-05.sh run || fail "driver rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  local log tarball
  log=$(latest_log m10-05)
  has "$log" "第 12 小时扰动：mqtt-stop"
  has "$log" "\[PASS\] 计划重启后引擎自动运行"
  has "$log" "第 72 小时扰动：end"
  has "$log" "RESULT: PASS"
  tarball=$(ls "$SANDBOX"/logs/m10-05-*.tar.gz)
  tar -tzf "$tarball" | grep -q "soak/marks.jsonl" || fail "marks missing from tarball"
  for label in kill-modbus mqtt-stop config-apply-rollback processor-reload storage-stop plc-unplug reboot; do
    tar -xzOf "$tarball" soak/marks.jsonl | grep -q "\"$label\"" || fail "no mark $label"
  done
  [ ! -e "$SANDBOX/soak" ] || fail "raw soak dir not removed"
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia-soak-driver.service" ] || fail "driver unit not removed"
  [ ! -e "$FIELD_STATE_ROOT/m10-05" ] || fail "soak state not removed"
  [ "$(state 's.get("nft_table", False)')" = False ] || fail "firewall table left"
  ! pgrep -f "soak.sh monitor $SANDBOX/soak" >/dev/null || fail "monitor still running"
  cp "$tarball" "$SANDBOX/soak-result.tar.gz"
}

test_m10_05_abort() {
  cargo xtask soak-config --out "$SOAK_CONFIG_DIR/soak.yaml"
  cargo xtask soak-config --extra-device --out "$SOAK_CONFIG_DIR/soak-extra.yaml"
  run m10-05.sh start --env "$ENV" --yes || fail "start rc $?"
  nft add table inet octavia_field '{ chain out { type filter hook output priority 0 ; } }'
  run m10-05.sh abort --env "$ENV" || fail "abort rc $?"
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia-soak-driver.service" ] || fail "driver unit left"
  [ "$(state 's.get("nft_table", False)')" = False ] || fail "firewall table left"
  ! pgrep -f "soak.sh monitor $SANDBOX/soak" >/dev/null || fail "monitor still running"
}

test_soak_sim() {
  mkdir -p "$SANDBOX/simrepo/tools/field/logs"
  python3 - "$FAKE_STATE/state.json" <<'EOF'
import json, sys
json.dump({"units": {}, "configs": [], "tokens": {}, "journal": [], "groups": {}, "nft": [], "calls": [], "sim_start": 1798500123}, open(sys.argv[1], "w"))
EOF
  run soak-sim.sh start --env "$ENV" || fail "rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  has "$SANDBOX/logs/sim-start.txt" "1798500123"
  [ -f "$FIELD_MOSQUITTO_CONF_DIR/octavia-soak.conf" ] || fail "mosquitto conf missing"
  run soak-sim.sh stop --env "$ENV"
  [ ! -e "$FIELD_MOSQUITTO_CONF_DIR/octavia-soak.conf" ] || fail "mosquitto conf left"
}

test_soak_report() {
  test_m10_05_soak_with_reboot
  mkdir -p "$SANDBOX/simrepo/tools/field/logs"
  echo 1798500000 >"$SANDBOX/simrepo/tools/field/logs/sim-start.txt"
  : >"$SANDBOX/simrepo/tools/field/logs/mqtt-sim00.log"
  local rc=0
  run soak-report.sh --env "$ENV" --tarball "$SANDBOX/soak-result.tar.gz" || rc=$?
  local report
  report=$(ls "$SANDBOX"/logs/soak-report-*.md) || fail "no report: $(tail -n 30 "$SANDBOX/run.out")"
  has "$report" "GATE-01" || fail "report: $(head -c 600 "$report") run: $(tail -n 25 "$SANDBOX/run.out")"
  has "$(latest_log soak-report)" "RESULT:"
}

test_package() {
  export FIELD_REPO="$SANDBOX/repo"
  mkdir -p "$FIELD_REPO"
  : >"$FIELD_REPO/Cargo.toml"
  : >"$FIELD_REPO/mise.toml"
  run package.sh --env "$ENV" --target musl || fail "rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  local log
  log=$(latest_log package)
  has "$log" "\[PASS\] 安装包已生成"
  has "$ENV" "^OCTAVIA_PACKAGE=$FIELD_REPO/target/package/octavia-0.1.0-x86_64-unknown-linux-musl.tar.gz$"
  has "$log" "RESULT: PASS"
  run package.sh --env "$ENV" || fail "auto target rc $?"
  grep -qE "^OCTAVIA_PACKAGE=$FIELD_REPO/target/package/octavia-0.1.0-x86_64-unknown-linux-(gnu|musl).tar.gz$" "$ENV" || fail "auto target not written"
  [ "$(grep -c '^OCTAVIA_PACKAGE=' "$ENV")" = 1 ] || fail "OCTAVIA_PACKAGE duplicated"
}

test_mac() {
  export FIELD_REPO="$SANDBOX/repo" FAKE_UNAME=Darwin
  mkdir -p "$FIELD_REPO/client/app/build/macos"
  run mac.sh || fail "rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  local log
  log=$(latest_log mac)
  has "$log" "\\[PASS\\] 构建 macOS 客户端"
  has "$log" "\\[PASS\\] 构建 iOS 客户端（不签名）"
  has "$log" "\\[PASS\\] C3 帧耗时测试（macOS GPU）"
  has "$log" "p95 build 2.2 ms"
  has "$log" "RESULT: PASS"
  [ ! -e "$FIELD_REPO/client/app/build" ] || fail "build output left behind"
  export FAKE_FLUTTER_DRIVE_RC=1
  local rc=0
  run mac.sh --skip-ios || rc=$?
  [ "$rc" = 1 ] || fail "perf failure rc $rc"
  has "$(latest_log mac)" "跳过 iOS 构建"
  unset FAKE_UNAME FAKE_FLUTTER_DRIVE_RC
  rc=0
  run mac.sh || rc=$?
  [ "$rc" = 1 ] || fail "non-mac rc $rc"
  has "$SANDBOX/run.out" "要在 macOS 上运行"
}

test_push() {
  export HOME="$SANDBOX/home"
  cp "$ENV" "$SANDBOX/push.env"
  run push.sh --env "$SANDBOX/push.env" --package "$SANDBOX/octavia.tar.gz" --soak || fail "rc $?: $(tail -n 30 "$SANDBOX/run.out")"
  [ -x "$SANDBOX/gw/verify.sh" ] || fail "verify.sh not pushed"
  [ -f "$SANDBOX/gw/soak/soak.sh" ] || fail "soak.sh not pushed"
  [ -f "$SANDBOX/gw/soak/soak-extra.yaml" ] || fail "soak-extra.yaml not pushed"
  has "$SANDBOX/gw/field.env" "OCTAVIA_PACKAGE=$SANDBOX/gw/octavia.tar.gz"
  [ ! -e "$SANDBOX/gw/logs" ] || fail "local logs were pushed"
}

test_verify_run_and_clean() {
  bash "$HERE/verify.sh" list | grep -q "m10-05" || fail "list"
  FIELD_ENV="$ENV" bash "$HERE/verify.sh" install --env "$ENV" >"$SANDBOX/run.out" 2>&1 || fail "verify install: $(tail -n 20 "$SANDBOX/run.out")"
  mkdir -p "$TMPDIR/octavia-field-m8-04.abc" "$FIELD_SYSTEMD_DIR/octavia.service.d" "$FIELD_STATE_ROOT/m10-02" "$SANDBOX/soak"
  : >"$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf"
  : >"$FIELD_SYSTEMD_DIR/octavia-field-m10-02.service"
  : >"$FIELD_MOSQUITTO_CONF_DIR/octavia-soak.conf"
  nft add table inet octavia_field x
  octavia token create octavia-field-999 --role viewer >/dev/null
  FIELD_ENV="$ENV" bash "$HERE/verify.sh" clean >"$SANDBOX/run.out" 2>&1
  has "$SANDBOX/run.out" "已清理"
  [ ! -e "$TMPDIR/octavia-field-m8-04.abc" ] || fail "temp dir left"
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] || fail "override left"
  [ ! -e "$FIELD_MOSQUITTO_CONF_DIR/octavia-soak.conf" ] || fail "mosquitto conf left"
  [ "$(state 's.get("nft_table", False)')" = False ] || fail "firewall left"
  [ "$(state 's["tokens"]["octavia-field-999"]["revoked"]')" = True ] || fail "test token not revoked"
  [ -e "$FIELD_STATE_ROOT/m10-02" ] || fail "pending state removed without --force"
  FIELD_ENV="$ENV" bash "$HERE/verify.sh" clean --force >"$SANDBOX/run.out" 2>&1
  [ ! -e "$FIELD_STATE_ROOT" ] || fail "state left after --force"
  [ ! -e "$FIELD_SYSTEMD_DIR/octavia-field-m10-02.service" ] || fail "unit left after --force"
  [ ! -e "$SANDBOX/soak" ] || fail "raw soak dir left after --force"
  ls "$SANDBOX"/logs/install-*.log >/dev/null || fail "logs removed without --logs"
  FIELD_ENV="$ENV" FIELD_LOG_DIR="$SANDBOX/logs" bash "$HERE/verify.sh" clean --logs >"$SANDBOX/run.out" 2>&1
}

ORIG_PATH="$PATH"
t missing-key test_missing_key
t missing-env-file test_missing_env_file
t install test_install
t m10-02-reboot test_m10_02_reboot_and_phase2
t m10-02-no-reboot test_m10_02_no_reboot_noninteractive
t m10-03 test_m10_03_watchdog
t m10-03-ctrl-c test_m10_03_interrupted_cleans_up
t m7-08 test_m7_08
t m8-04 test_m8_04_rtu
t m8-04-failures test_m8_04_failures
t m8-10-match test_m8_10_plc_matches
t m8-10-mismatch test_m8_10_plc_mismatch
t m10-05-soak test_m10_05_soak_with_reboot
t m10-05-abort test_m10_05_abort
t soak-sim test_soak_sim
t soak-report test_soak_report
t package test_package
t mac test_mac
t push test_push
t verify test_verify_run_and_clean

echo "selftest: $PASSED passed, $FAILED failed${FAILS:+ (}${FAILS# }${FAILS:+)}"
[ "$FAILED" = 0 ]
