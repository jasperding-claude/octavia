#!/usr/bin/env bash
# M10-02 服务安装与自启（现场手册第 3 节）。在网关上运行，先用 install.sh 装好。
#   m10-02.sh [--env 文件] [--yes-reboot]
# 第一阶段：强杀引擎进程，确认 systemd 自动拉起；记录配置历史；然后重启网关。
# 第二阶段：开机后由一次性 systemd 单元自动运行，确认没人操作时服务已在运行、配置历史没丢，
#           结果接着写进同一个日志。重启需要 --yes-reboot 或在终端确认。
usage() { sed -n '2,6p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_parse_args "$@"
need_root "$@"
field_init m10-02 "$@"
# 跨重启的状态（第一阶段的判定、重启前的配置历史），第二阶段结束时删除
STATE="$(state_dir m10-02)/m10-02"

phase1() {
  local yes=0 a pid0 restarts0 pid1
  for a in "${FIELD_ARGS[@]}"; do
    case "$a" in --yes-reboot) yes=1 ;; *) die "未知参数：$a" ;; esac
  done
  check "服务 active" test "$(systemctl is-active octavia)" = active
  check "服务开机自启（enabled）" test "$(systemctl is-enabled octavia)" = enabled
  pid0=$(unit_prop MainPID)
  restarts0=$(unit_prop NRestarts)
  note "kill 前：MainPID=$pid0 NRestarts=$restarts0"
  [ -n "$pid0" ] && [ "$pid0" != 0 ] || die "服务没有在运行，先运行 install.sh"
  step "kill -9 engine" kill -9 "$pid0"
  local t0
  t0=$(now)
  restarted() {
    local p
    p=$(unit_prop MainPID)
    [ -n "$p" ] && [ "$p" != 0 ] && [ "$p" != "$pid0" ] && svc_active
  }
  if wait_for 30 1 restarted; then
    pid1=$(unit_prop MainPID)
    record PASS "kill -9 后自动重启" "$(($(now) - t0)) 秒，MainPID $pid0 → $pid1"
  else
    record FAIL "kill -9 后自动重启" "30 秒内没有恢复"
  fi
  check "NRestarts 增加" test "$(unit_prop NRestarts)" -gt "$restarts0"
  step "wait for engine API" wait_for 60 2 octavia_json status >/dev/null
  octavia_json status >"$STATE.status.json"
  check "重启后 host 在线" fieldtool devices-online "$STATE.status.json" host
  octavia_json config history >"$STATE.history.json"
  step "config history" cat "$STATE.history.json"

  if [ "$yes" != 1 ] && ! confirm "现在重启网关，开机后自动完成第二阶段。继续？"; then
    note "没有重启。之后运行 m10-02.sh --yes-reboot 重做。"
    MANUAL_PENDING=$((MANUAL_PENDING + 1))
    drop_state m10-02
    field_finish
  fi
  printf '%s\n' "${CHECK_RESULTS[@]}" >"$STATE.results"
  printf '%s\n' "${CHECK_NAMES[@]}" >"$STATE.names"
  date +%s >"$STATE.reboot"
  schedule_after_boot m10-02 "$FIELD_DIR/m10-02.sh"
  say ""
  say "第一阶段完成。网关 10 秒后重启；开机后第二阶段自动运行，结果写进同一个日志：$FIELD_LOG"
  say "开机几分钟后可以运行 tail -n 30 $FIELD_LOG 查看。"
  sleep 10
  trap - EXIT
  reboot
  exit 0
}

phase2() {
  local i=0 name
  unschedule_after_boot m10-02
  # 恢复第一阶段的判定结果，一起汇总
  if [ -f "$STATE.results" ]; then
    while IFS= read -r name; do
      CHECK_NAMES+=("$name")
    done <"$STATE.names"
    while IFS= read -r name; do
      CHECK_RESULTS+=("$name")
      i=$((i + 1))
    done <"$STATE.results"
  fi
  note "开机后 $(($(now) - $(cat "$STATE.reboot" 2>/dev/null || now))) 秒运行第二阶段"
  check "开机后服务自动运行（没有人工操作）" wait_for 120 2 svc_active
  step "wait for engine API" wait_for 120 2 octavia_json status >/dev/null
  octavia_json status >"$STATE.status2.json"
  check "开机后 host 在线" fieldtool devices-online "$STATE.status2.json" host
  octavia_json config history >"$STATE.history2.json"
  step "config history after reboot" cat "$STATE.history2.json"
  check "配置历史没有丢失" python3 -c '
import json, sys
before = [h["version"] for h in json.load(open(sys.argv[1]))]
after = [h["version"] for h in json.load(open(sys.argv[2]))]
sys.exit(0 if before and set(before) <= set(after) else 1)' "$STATE.history.json" "$STATE.history2.json"
  drop_state m10-02
  field_finish
}

case " ${FIELD_ARGS[*]} " in
  *" --phase2 "*) phase2 ;;
  *) phase1 ;;
esac
