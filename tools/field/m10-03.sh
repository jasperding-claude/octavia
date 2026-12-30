#!/usr/bin/env bash
# M10-03 systemd 看门狗（现场手册第 4 节）。在网关上运行，先用 install.sh 装好。
#   m10-03.sh [--env 文件] [--stall-after 60] [--cycles 2]
# 写一个临时的 systemd 覆盖，让引擎启动 60 秒后停止采集（开发模式开关 --test-stall-after），
# 记录每次「停住 → 被 systemd 重启」用了多少秒，看到 2 次后删掉覆盖、恢复正常，再观察 2 分钟。
# 覆盖在脚本结束时一定会删掉（包括失败和 Ctrl-C）。
usage() { sed -n '2,6p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_parse_args "$@"
need_root "$@"
field_init m10-03 "$@"

STALL=60
CYCLES=2
set -- "${FIELD_ARGS[@]}"
while [ $# -gt 0 ]; do
  case "$1" in
    --stall-after) STALL="$2"; shift 2 ;;
    --cycles) CYCLES="$2"; shift 2 ;;
    *) die "未知参数：$1" ;;
  esac
done
DIR="${OCTAVIA_INSTALL_DIR:-/opt/octavia}"
DATA="${OCTAVIA_DATA:-/var/lib/octavia}"
DROPIN_DIR=$SYSTEMD_DIR/octavia.service.d
DROPIN="$DROPIN_DIR/zz-field-stall.conf"
LIMIT=32 # 验收上限 30 秒，加 2 秒误差

svc_active || die "服务没有在运行，先运行 install.sh"

revert() {
  rm -f "$DROPIN"
  rmdir "$DROPIN_DIR" 2>/dev/null || true
  systemctl daemon-reload
  systemctl restart octavia
}
on_cleanup revert

mkdir -p "$DROPIN_DIR"
cat >"$DROPIN" <<EOF
# 现场测试 M10-03 的临时覆盖（tools/field/m10-03.sh），测试结束自动删除
[Service]
ExecStart=
ExecStart=$DIR/bin/octavia-engine run --data-dir $DATA --dev-mode --test-stall-after $STALL
EOF
step "write override" cat "$DROPIN"
step "daemon-reload" systemctl daemon-reload
step "restart with stall override" systemctl restart octavia
# 重启之后再检查单元设置：systemctl show 显示的是已加载的设置
check "单元配置了 WatchdogSec=15" test "$(unit_prop WatchdogUSec)" = 15s
check "单元配置了 TimeoutAbortSec=5（看门狗终止后最多等 5 秒生成崩溃转储）" test "$(unit_prop TimeoutAbortUSec)" = 5s

# 每个周期：记下启动时刻（ExecMainStartTimestamp），停住时刻 = 启动 + STALL 秒，
# 等 MainPID 变化（被看门狗杀掉并重启），重启时刻 - 停住时刻就是看门狗反应时间。
start_ts() { date -d "$(unit_prop ExecMainStartTimestamp)" +%s 2>/dev/null; }
restarts0=$(unit_prop NRestarts)
since=$(date '+%Y-%m-%d %H:%M:%S')
n=0
worst=0
while [ "$n" -lt "$CYCLES" ]; do
  pid=$(unit_prop MainPID)
  started=$(start_ts)
  note "周期 $((n + 1))：MainPID=$pid 启动于 $(date -d "@$started" '+%T')，预计 $(date -d "@$((started + STALL))" '+%T') 停住"
  changed() {
    local p
    p=$(unit_prop MainPID)
    [ -n "$p" ] && [ "$p" != 0 ] && [ "$p" != "$pid" ]
  }
  if ! wait_for $((STALL + LIMIT + 60)) 1 changed; then
    record FAIL "第 $((n + 1)) 次停住后被重启" "等了 $((STALL + LIMIT + 60)) 秒没有重启"
    break
  fi
  restarted=$(start_ts)
  took=$((restarted - started - STALL))
  # 拆成两段：停住 → systemd 判定超时（引擎停止心跳 + WatchdogSec），超时 → 重新拉起（终止进程、崩溃转储、RestartSec）
  timeout_at=$(journalctl -u octavia --since "@$((started + STALL))" -o short-unix --no-pager 2>/dev/null |
    grep -m1 -i 'watchdog timeout' | cut -d. -f1)
  if [ -n "$timeout_at" ] && [ "$timeout_at" -ge "$((started + STALL))" ] 2>/dev/null; then
    note "第 $((n + 1)) 次：停住 → 判定超时 $((timeout_at - started - STALL)) 秒，判定超时 → 重新拉起 $((restarted - timeout_at)) 秒"
  fi
  [ "$took" -gt "$worst" ] && worst=$took
  if [ "$took" -le "$LIMIT" ]; then
    record PASS "第 $((n + 1)) 次停住后被重启" "停住到重启 ${took} 秒（上限 30 秒）"
  else
    record FAIL "第 $((n + 1)) 次停住后被重启" "停住到重启 ${took} 秒，超过 30 秒"
  fi
  n=$((n + 1))
done
note "最长反应时间 ${worst} 秒"
check "NRestarts 随之增加" test "$(unit_prop NRestarts)" -ge $((restarts0 + CYCLES))
step "journal: watchdog lines" bash -c "journalctl -u octavia --since '$since' --no-pager | grep -i 'watchdog' | tail -n 20"
check "日志里有 Watchdog timeout" bash -c "journalctl -u octavia --since '$since' --no-pager | grep -qi 'watchdog timeout'"

# 删掉覆盖并恢复正常（cleanup 里也会做一次，这里先做是为了观察恢复后的稳定性）
CLEANUPS=()
step "revert override" revert
pid=$(unit_prop MainPID)
restarts=$(unit_prop NRestarts)
note "恢复后观察 120 秒，MainPID=$pid"
sleep 120
check "恢复后服务稳定运行 2 分钟" bash -c "[ '$(unit_prop MainPID)' = '$pid' ] && [ '$(unit_prop NRestarts)' = '$restarts' ] && systemctl is-active --quiet octavia"
check "覆盖文件已删除" test ! -e "$DROPIN"
field_finish
