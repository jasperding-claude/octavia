#!/usr/bin/env bash
# 浸泡用的仿真机和 MQTT 服务器（现场手册 7.2 节）。在仿真机上、仓库目录里运行。
#   soak-sim.sh start [--env 文件] [--mqtt-only|--sim-only]
#   soak-sim.sh status
#   soak-sim.sh stop        停止仿真器和 MQTT 记录、删除为浸泡加的 Mosquitto 配置
# start：构建并启动 modbus-sim（8 台设备，第 7 台周期性故障），用 systemd 托管，退出登录也不停；
# 如果 MQTT 服务器也在这台机器上（默认），配置 Mosquitto 允许局域网连接，并开始记录 sim00 的消息。
# MQTT 服务器在另一台机器上时，那台机器只运行 start --mqtt-only，这台运行 start --sim-only。
# 仿真器启动时间和 MQTT 记录写在 logs/ 下，soak-report.sh 会来取。浸泡期间不要停仿真器。
usage() { sed -n '2,9p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_parse_args "$@"
need_root "$@"
set -- "${FIELD_ARGS[@]}"
CMD="${1:-}"
[ -n "$CMD" ] && shift
REPO=$(cd "$FIELD_DIR/../.." && pwd)
LOGDIR="${FIELD_LOG_DIR:-$FIELD_DIR/logs}"
CONF=$MOSQUITTO_CONF_DIR/octavia-soak.conf

start_sim() {
  local line started
  [ -f "$REPO/Cargo.toml" ] || die "soak-sim.sh 要在仓库里运行（需要构建 modbus-sim）"
  step "build modbus-sim" bash -c "cd '$REPO' && cargo build --release -p octavia-modbus-sim" || die "构建失败"
  systemctl stop octavia-soak-sim 2>/dev/null || true
  systemctl reset-failed octavia-soak-sim 2>/dev/null || true
  step "start modbus-sim" systemd-run --unit octavia-soak-sim --description "Octavia soak modbus-sim" \
    "$REPO/target/release/modbus-sim" --bind 0.0.0.0 --fault-device 7 || die "启动失败"
  started_line() { journalctl -u octavia-soak-sim --no-pager -o cat | grep -m1 'started at unix'; }
  wait_for 30 1 started_line >/dev/null || die "30 秒内没看到 modbus-sim 启动"
  line=$(started_line)
  started=$(echo "$line" | grep -o 'unix [0-9]*' | cut -d' ' -f2)
  echo "$started" >"$LOGDIR/sim-start.txt"
  keep "$LOGDIR/sim-start.txt"
  record PASS "modbus-sim 已启动" "started at unix $started（报告用 --sim-start）"
  check "modbus-sim 端口 15020-15027 在监听" bash -c 'for p in $(seq 15020 15027); do ss -ltn | grep -q ":$p " || exit 1; done'
}

start_mqtt() {
  command -v mosquitto >/dev/null || die "没装 Mosquitto：sudo apt-get install -y mosquitto mosquitto-clients"
  command -v mosquitto_sub >/dev/null || die "没装 mosquitto_sub：sudo apt-get install -y mosquitto-clients"
  mkdir -p "$(dirname "$CONF")"
  printf '# Octavia 浸泡测试（tools/field/soak-sim.sh），stop 时删除\nlistener %s\nallow_anonymous true\n' "${MQTT_PORT:-1883}" >"$CONF"
  step "restart mosquitto" systemctl restart mosquitto || die "Mosquitto 重启失败"
  systemctl stop octavia-soak-mqttsub 2>/dev/null || true
  systemctl reset-failed octavia-soak-mqttsub 2>/dev/null || true
  step "start MQTT recorder" systemd-run --unit octavia-soak-mqttsub --description "Octavia soak MQTT recorder" \
    -p "StandardOutput=append:$LOGDIR/mqtt-sim00.log" \
    mosquitto_sub -h 127.0.0.1 -p "${MQTT_PORT:-1883}" -c -i soak-check -q 1 -t 'octavia/soak-gw/sim00' ||
    die "启动 MQTT 记录失败"
  keep "$LOGDIR/mqtt-sim00.log"
  check "Mosquitto 在监听 ${MQTT_PORT:-1883}" bash -c "ss -ltn | grep -q ':${MQTT_PORT:-1883} '"
  check "MQTT 记录进程在运行" systemctl is-active --quiet octavia-soak-mqttsub
}

case "$CMD" in
  start)
    field_init soak-sim --env "$FIELD_ENV"
    mkdir -p "$LOGDIR"
    case "${1:-}" in
      --mqtt-only) start_mqtt ;;
      --sim-only) start_sim ;;
      "") start_sim; start_mqtt ;;
      *) die "未知参数：$1" ;;
    esac
    say "保持这台机器开机，浸泡结束前不要停止。"
    field_finish
    ;;
  status)
    load_env
    for u in octavia-soak-sim octavia-soak-mqttsub; do say "$u: $(systemctl is-active "$u" 2>/dev/null)"; done
    [ -f "$LOGDIR/sim-start.txt" ] && say "sim-start: $(cat "$LOGDIR/sim-start.txt")"
    [ -f "$LOGDIR/mqtt-sim00.log" ] && say "mqtt-sim00.log: $(wc -l <"$LOGDIR/mqtt-sim00.log") 行"
    ;;
  stop)
    load_env
    systemctl stop octavia-soak-sim octavia-soak-mqttsub 2>/dev/null || true
    systemctl reset-failed octavia-soak-sim octavia-soak-mqttsub 2>/dev/null || true
    if [ -f "$CONF" ]; then rm -f "$CONF" && systemctl restart mosquitto; fi
    say "仿真器和 MQTT 记录已停止，浸泡用的 Mosquitto 配置已删除。"
    ;;
  *) usage; exit 2 ;;
esac
