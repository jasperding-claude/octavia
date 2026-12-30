#!/usr/bin/env bash
# M10-05 72 小时浸泡（现场手册第 7 节）。在网关上运行。
#   m10-05.sh start [--env 文件] [--yes]   清空重装、应用浸泡配置、开始记录，并安装自动执行扰动的后台服务
#   m10-05.sh status                       进度、下一个扰动、最近一次记录、磁盘
#   m10-05.sh mark <标记> <start|end|point> 手动打标记（SOAK_PLC_UNPLUG=manual 时插回网线后用）
#   m10-05.sh abort                        停止浸泡：停后台服务和记录、删防火墙规则，保留数据
#
# 准备：仿真机和 MQTT 服务器先运行 soak-sim.sh；在电脑上运行 push.sh --soak 把脚本和浸泡配置
# （soak.yaml、soak-extra.yaml）拷到网关。start 之后不用再操作：后台服务 octavia-soak-driver
# 按现场手册 7.3 节的时间表在第 6、12、24、30、36、48、60 小时自动做扰动（SOAK_DURATION 小于 72h
# 时按比例提前，用于演练），第 60 小时重启网关后自动继续，第 72 小时收集数据，打包成
# logs/m10-05-<主机>-<时间>.tar.gz（发给 Claude 或用 soak-report.sh 出报告），然后删除原始记录目录。
usage() { sed -n '2,13p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_parse_args "$@"
need_root "$@"
set -- "${FIELD_ARGS[@]}"
CMD="${1:-}"
[ -n "$CMD" ] && shift
STATE_DIR=$FIELD_STATE_ROOT/m10-05
STATE="$STATE_DIR/state"
UNIT=octavia-soak-driver
# 浸泡记录目录以 field.env 的 SOAK_DIR 为准，所以在 load_env 之后再定（见文件末尾的 case）
SOAK=/root/soak
SOAKSH="$FIELD_DIR/../soak/soak.sh"
[ -f "$SOAKSH" ] || SOAKSH="$FIELD_DIR/soak/soak.sh"

# 扰动表：<第几小时> <名称>（现场手册 7.3 节）
SCHEDULE="6 kill-modbus
12 mqtt-stop
24 config-apply-rollback
30 processor-reload
36 storage-stop
48 plc-unplug
60 reboot
72 end"

st() { grep -m1 "^$1=" "$STATE" 2>/dev/null | cut -d= -f2-; }
st_set() {
  mkdir -p "$STATE_DIR"
  touch "$STATE"
  if grep -q "^$1=" "$STATE"; then sed -i "s|^$1=.*|$1=$2|" "$STATE"; else echo "$1=$2" >>"$STATE"; fi
}
done_event() { grep -qx "done=$1" "$STATE" 2>/dev/null; }
mark() { bash "$SOAKSH" mark "$SOAK" "$@"; }

# ---------- 防火墙（模拟 MQTT 中断、拔 PLC 网线；规则都带 octavia-field 标识，结束必删） ----------
fw_block() { # fw_block <主机> <端口>
  if command -v nft >/dev/null; then
    nft list table inet octavia_field >/dev/null 2>&1 ||
      nft add table inet octavia_field '{ chain out { type filter hook output priority 0 ; } }'
    nft add rule inet octavia_field out ip daddr "$1" tcp dport "$2" counter reject with tcp reset
  else
    iptables -I OUTPUT -d "$1" -p tcp --dport "$2" -m comment --comment octavia-field -j REJECT --reject-with tcp-reset
  fi
}
fw_clear() {
  if command -v nft >/dev/null; then
    nft delete table inet octavia_field 2>/dev/null || true
  fi
  if command -v iptables >/dev/null; then
    while iptables -S OUTPUT 2>/dev/null | grep -q octavia-field; do
      local rule
      rule=$(iptables -S OUTPUT | grep -m1 octavia-field | sed 's/^-A /-D /')
      # shellcheck disable=SC2086
      iptables $rule || break
    done
  fi
}

scale_secs() { # 按 SOAK_DURATION / 72h 缩放，最短 60 秒
  local s=$(($1 * $(st duration) / 259200))
  [ "$s" -lt 60 ] && s=60
  echo "$s"
}

device_ids() {
  echo mb00 mb01 mb02 mb03 mb04 mb05 mb06 mb07 sim00 sim01 host
  [ -n "${PLC_HOST:-}" ] && echo plc01
}
all_online() {
  octavia_json status >"$FIELD_WORK/status.json" 2>/dev/null || return 1
  # shellcheck disable=SC2046
  fieldtool devices-online "$FIELD_WORK/status.json" $(device_ids) >/dev/null
}

start_monitor() {
  pkill -f "soak.sh monitor $SOAK" 2>/dev/null || true
  nohup bash "$SOAKSH" monitor "$SOAK" 10 >/dev/null 2>&1 &
  note "开始记录（每 10 秒），pid $!"
}
stop_monitor() { pkill -f "soak.sh monitor $SOAK" 2>/dev/null || true; }

# ---------- start ----------
cmd_start() {
  local yes=0 a cfg start
  for a in "$@"; do case "$a" in --yes) yes=1 ;; *) die "未知参数：$a" ;; esac; done
  field_init m10-05 --env "$FIELD_ENV"
  require_keys OCTAVIA_PACKAGE SOAK_DURATION
  cfg="${SOAK_CONFIG_DIR:-$FIELD_DIR/soak}"
  [ -f "$cfg/soak.yaml" ] && [ -f "$cfg/soak-extra.yaml" ] ||
    die "找不到 $cfg/soak.yaml 和 soak-extra.yaml。先在电脑上运行 push.sh --soak"
  if systemctl is-active --quiet "$UNIT" 2>/dev/null; then die "浸泡已经在进行中（m10-05.sh status 查看）"; fi
  if [ "$yes" != 1 ] && ! confirm "开始浸泡会卸载并删除网关上现有的 Octavia 数据，然后重新安装。继续？"; then
    die "已取消"
  fi
  rm -rf "$STATE_DIR" "$SOAK"
  mkdir -p "$STATE_DIR" "$SOAK"
  st_set log "$FIELD_LOG"
  st_set duration "$(to_seconds "$SOAK_DURATION")"
  # install.sh 的输出经由本脚本写进同一个日志，所以它自己的日志指向 /dev/null
  FIELD_NONINTERACTIVE=1 FIELD_LOG=/dev/null step "clean reinstall" bash "$FIELD_DIR/install.sh" --env "$FIELD_ENV" --clean ||
    die "重装失败"
  step "config validate" "$OCTAVIA" config validate -f "$cfg/soak.yaml" || die "浸泡配置校验没通过"
  step "config apply" "$OCTAVIA" config apply -f "$cfg/soak.yaml" || die "应用浸泡配置失败"
  if wait_for 180 5 all_online; then
    record PASS "全部设备在线" "$(device_ids | tr '\n' ' ')"
  else
    cat "$FIELD_WORK/status.json" 2>/dev/null
    record FAIL "全部设备在线" "3 分钟内没有全部上线，检查仿真机、MQTT 服务器和 PLC"
    field_finish
  fi
  start=$(now)
  st_set start "$start"
  start_monitor
  note "浸泡起点 $start（$(date -d "@$start" '+%F %T')），时长 $(st duration) 秒"
  while read -r h name; do
    note "  第 ${h} 小时 → $(date -d "@$((start + h * $(st duration) / 72))" '+%F %T')  $name"
  done <<<"$SCHEDULE"
  cat >"$SYSTEMD_DIR/$UNIT.service" <<EOF
[Unit]
Description=Octavia soak test driver (tools/field/m10-05.sh)
After=octavia.service network-online.target
Wants=network-online.target

[Service]
Type=simple
Environment=FIELD_ENV=$FIELD_ENV
Environment=FIELD_NONINTERACTIVE=1
ExecStart=/bin/bash $FIELD_DIR/m10-05.sh run
Restart=on-failure
RestartSec=30

[Install]
WantedBy=multi-user.target
EOF
  systemctl daemon-reload
  systemctl enable --now "$UNIT"
  check "后台服务 $UNIT 已启动" systemctl is-active --quiet "$UNIT"
  say ""
  say "浸泡已开始，之后不用操作网关。随时可以运行：$0 status"
  say "结束后，在电脑上运行 tools/field/verify.sh soak-report 生成报告。"
  field_finish
}

# ---------- 扰动 ----------
ev_kill-modbus() {
  mark kill-modbus point
  pkill -9 -f plugins/octavia.driver.modbus/ && note "已强杀 Modbus sidecar"
}
ev_mqtt-stop() {
  local d
  d=$(scale_secs 600)
  mark mqtt-stop start
  case "${SOAK_MQTT_OUTAGE:-firewall}" in
    ssh) ssh -o BatchMode=yes "$MQTT_SSH" sudo systemctl stop mosquitto ;;
    local) systemctl stop mosquitto ;;
    *) fw_block "$MQTT_HOST" "${MQTT_PORT:-1883}" ;;
  esac
  note "MQTT 中断 $d 秒（方式 ${SOAK_MQTT_OUTAGE:-firewall}）"
  sleep "$d"
  case "${SOAK_MQTT_OUTAGE:-firewall}" in
    ssh) ssh -o BatchMode=yes "$MQTT_SSH" sudo systemctl start mosquitto ;;
    local) systemctl start mosquitto ;;
    *) fw_clear ;;
  esac
  mark mqtt-stop end
}
ev_config-apply-rollback() {
  local n
  n=$(octavia_json config get | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')
  mark config-apply-rollback start
  "$OCTAVIA" config apply -f "${SOAK_CONFIG_DIR:-$FIELD_DIR/soak}/soak-extra.yaml" --base-version "$n"
  extra_online() { octavia_json device get sim-extra >"$FIELD_WORK/extra.json" && fieldtool device "$FIELD_WORK/extra.json" >/dev/null; }
  if wait_for 60 3 extra_online; then note "sim-extra 在线"; else note "sim-extra 60 秒内没有上线"; fi
  sleep "$(scale_secs 60)"
  "$OCTAVIA" config rollback "$n"
  mark config-apply-rollback end
}
ev_processor-reload() {
  local dir
  dir=$(ls -d "${OCTAVIA_INSTALL_DIR:-/opt/octavia}"/plugins/octavia.processor.scale/*/ | head -n 1)
  mark processor-reload point
  "$OCTAVIA" processor reload octavia.processor.scale "${dir%/}"
}
ev_storage-stop() {
  local d
  d=$(scale_secs 300)
  mark storage-stop start
  pkill -STOP -f plugins/octavia.storage.sqlite/
  note "存储 sidecar 暂停 $d 秒"
  sleep "$d"
  pkill -CONT -f plugins/octavia.storage.sqlite/
  mark storage-stop end
}
ev_plc-unplug() {
  local d mode="${SOAK_PLC_UNPLUG:-firewall}"
  d=$(scale_secs 300)
  if [ -z "${PLC_HOST:-}" ] || [ "$mode" = skip ]; then
    note "跳过拔 PLC 网线（没有 PLC 或 SOAK_PLC_UNPLUG=skip）"
    return 0
  fi
  if [ "$mode" = manual ]; then
    mark plc-unplug start
    wall "Octavia 浸泡：现在请拔掉 PLC 网线，$d 秒后插回，然后运行 $0 mark plc-unplug end" 2>/dev/null || true
    note "等待人工拔线并运行 mark plc-unplug end"
    wait_for $((d * 6)) 10 grep -q '"label":"plc-unplug","phase":"end"' "$SOAK/marks.jsonl" ||
      note "等了 $((d * 6)) 秒还没有 plc-unplug end 标记，继续"
    return 0
  fi
  mark plc-unplug start
  fw_block "$PLC_HOST" "${PLC_PORT:-502}"
  note "挡住到 PLC 的连接 $d 秒（模拟拔网线）"
  sleep "$d"
  fw_clear
  mark plc-unplug end
}
ev_reboot() {
  mark reboot start
  st_set rebooting 1
  if [ "${SOAK_REBOOT:-1}" = 1 ]; then
    note "计划重启网关"
    stop_monitor
    sync
    reboot
    sleep 600 # 等系统把本进程停掉
  else
    note "SOAK_REBOOT=0：只重启引擎服务（演练）"
    systemctl restart octavia
    after_reboot
  fi
}
after_reboot() {
  if wait_for 180 5 svc_active; then
    record PASS "计划重启后引擎自动运行"
  else
    record FAIL "计划重启后引擎自动运行" "3 分钟内服务没有起来"
  fi
  start_monitor
  wait_for 300 5 all_online || note "重启后 5 分钟内没有全部设备在线"
  mark reboot end
  sed -i '/^rebooting=/d' "$STATE"
}
ev_end() {
  local start end tarball pts
  start=$(st start)
  end=$(now)
  st_set end "$end"
  stop_monitor
  pts="mb00_r0 mb03_r500 mb07_r0 sim00_s0 sim01_s999 cpu_usage"
  for p in ${PLC_POINTS:-}; do pts="$pts ${p%%:*}"; done
  # shellcheck disable=SC2086
  step "collect" bash "$SOAKSH" collect "$SOAK" "$start" "$end" $pts
  printf 'start=%s\nend=%s\nduration=%s\n' "$start" "$end" "$(st duration)" >"$SOAK/times.env"
  cp "$FIELD_LOG" "$SOAK/" 2>/dev/null || true
  tarball="$(dirname "$FIELD_LOG")/m10-05-$(hostname)-$(date -u -d "@$start" +%Y%m%d-%H%M%S).tar.gz"
  step "pack" tar -czf "$tarball" -C "$(dirname "$SOAK")" "$(basename "$SOAK")" && keep "$tarball"
  # 原始记录目录已经打进包里，删掉
  [ -s "$tarball" ] && rm -rf "$SOAK"
  record PASS "浸泡完成并打包" "$tarball"
  systemctl disable "$UNIT" >/dev/null 2>&1 || true
  rm -f "$SYSTEMD_DIR/$UNIT.service"
  systemctl daemon-reload
  rm -rf "$STATE_DIR"
  rmdir "$FIELD_STATE_ROOT" 2>/dev/null || true
  say "在电脑上运行 tools/field/verify.sh soak-report 取回数据并生成报告。"
}

cmd_run() {
  [ -f "$STATE" ] || die "没有进行中的浸泡"
  FIELD_LOG=$(st log)
  export FIELD_LOG
  field_init m10-05 --env "$FIELD_ENV"
  on_cleanup fw_clear
  if [ "$(st rebooting)" = 1 ]; then
    after_reboot
    echo "done=reboot" >>"$STATE"
  else
    pgrep -f "soak.sh monitor $SOAK" >/dev/null || start_monitor
  fi
  local start dur h name at
  start=$(st start)
  dur=$(st duration)
  while read -r h name; do
    done_event "$name" && continue
    at=$((start + h * dur / 72))
    if [ "$(now)" -lt "$at" ]; then
      note "下一个：$name，$(date -d "@$at" '+%F %T')"
      while [ "$(now)" -lt "$at" ]; do sleep $((at - $(now) > 60 ? 60 : at - $(now))); done
    fi
    say ""
    say "==== 第 ${h} 小时扰动：$name（$(ts)）"
    "ev_$name"
    [ "$name" = end ] && break
    echo "done=$name" >>"$STATE"
  done <<<"$SCHEDULE"
  field_finish
}

cmd_status() {
  [ -f "$STATE" ] || { say "没有进行中的浸泡。"; exit 0; }
  local start dur h name at last
  start=$(st start)
  dur=$(st duration)
  say "浸泡起点：$(date -d "@$start" '+%F %T')，已进行 $(( ($(now) - start) / 3600 )) 小时 / 共 $((dur / 3600)) 小时"
  say "后台服务：$(systemctl is-active "$UNIT")"
  while read -r h name; do
    at=$((start + h * dur / 72))
    if done_event "$name"; then say "  [完成] 第 ${h} 小时 $name"; else say "  [待做] 第 ${h} 小时 $name  $(date -d "@$at" '+%F %T')"; fi
  done <<<"$SCHEDULE"
  last=$(tail -n 1 "$SOAK/monitor.jsonl" 2>/dev/null | cut -c1-200)
  say "最近一次记录：${last:-无}"
  df -h "${OCTAVIA_DATA:-/var/lib/octavia}" | tail -1
  say "日志：$(st log)"
}

cmd_abort() {
  systemctl disable --now "$UNIT" >/dev/null 2>&1 || true
  rm -f "$SYSTEMD_DIR/$UNIT.service"
  systemctl daemon-reload
  stop_monitor
  pkill -CONT -f plugins/octavia.storage.sqlite/ 2>/dev/null || true
  fw_clear
  say "已停止浸泡：后台服务、记录进程、防火墙规则都已删除。记录目录 $SOAK 和状态 $STATE_DIR 保留，"
  say "不需要时运行 verify.sh clean 清理。"
}

case "$CMD" in
  start) load_env; SOAK="${SOAK_DIR:-/root/soak}"; cmd_start "$@" ;;
  run) load_env; SOAK="${SOAK_DIR:-/root/soak}"; cmd_run ;;
  status) load_env; SOAK="${SOAK_DIR:-/root/soak}"; cmd_status ;;
  mark) load_env; SOAK="${SOAK_DIR:-/root/soak}"; mark "$@" ;;
  abort) load_env; SOAK="${SOAK_DIR:-/root/soak}"; cmd_abort ;;
  *) usage; exit 2 ;;
esac
