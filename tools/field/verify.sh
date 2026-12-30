#!/usr/bin/env bash
# 现场测试的统一入口（现场手册）。
#   verify.sh list                       列出全部用例、在哪台机器上运行
#   verify.sh <用例> [参数...]           运行一个用例，结束后自动清理临时数据，只留要发给 Claude 的文件
#   verify.sh clean [选项]               清理这台机器上现场测试留下的东西（日志和报告默认保留）
#       --logs         连日志、报告、数据包一起删（已经发给 Claude 之后用）
#       --force        也停掉进行中的浸泡或等待重启后继续的测试，删除它们的状态和浸泡原始数据
#       --engine-data  卸载 Octavia 并删除引擎数据（浸泡结束、报告出来之后用，会再问一次）
#       --all          以上全部，并删除拷到网关上的脚本目录（只在 push.sh 拷过去的副本里生效）
# 用例：package push install m10-02 m10-03 m7-08 m8-04 m8-10 soak-sim m10-05 soak-report
# 这个脚本也要能在 macOS 自带的 bash 3.2 上运行。
FIELD_DIR=$(cd "$(dirname "$0")" && pwd)
# 引擎数据目录和浸泡目录以 field.env 为准（没有就用默认值）
FIELD_ENV="${FIELD_ENV:-$FIELD_DIR/field.env}"
env_value() { [ -f "$FIELD_ENV" ] && sed -n "s/^$1=//p" "$FIELD_ENV" | tail -1; }
OCTAVIA_DATA="${OCTAVIA_DATA:-$(env_value OCTAVIA_DATA)}"
OCTAVIA_DATA="${OCTAVIA_DATA:-/var/lib/octavia}"
# 脚本会写到的系统位置。自测（selftest.sh）把它们指到临时目录，正式运行不用设
SYSTEMD_DIR="${FIELD_SYSTEMD_DIR:-/etc/systemd/system}"
FIELD_STATE_ROOT="${FIELD_STATE_ROOT:-/var/lib/octavia-field}"
BIN_DIR="${FIELD_BIN_DIR:-/usr/local/bin}"
MOSQUITTO_CONF_DIR="${FIELD_MOSQUITTO_CONF_DIR:-/etc/mosquitto/conf.d}"
say() { printf '%s\n' "$*"; }

list() {
  cat <<'EOF'
用例         在哪台机器上运行                    说明
package      有仓库的 Linux 机器（仓库里）       构建安装包，路径自动写进 field.env（--target gnu|musl）
push         你的电脑（仓库里）                  把脚本拷到网关；--package 带上安装包，--soak 带上浸泡配置
install      网关                                安装为 systemd 服务并检查（--clean 先清空）
m10-02       网关                                服务自启：强杀进程、重启网关后自动恢复（会重启网关）
m10-03       网关                                systemd 看门狗：引擎卡住后 30 秒内被重启
m7-08        你的电脑（装了 Claude Code）        第三方 MCP 客户端连接
m8-04        网关（接 RS-485 仪表）              Modbus RTU 连续采集 1 小时
m8-10        网关（PLC、OPC UA 服务器）          Modbus TCP、OPC UA 连续采集 1 小时
soak-sim     仿真机 / MQTT 服务器（仓库里）      浸泡用的仿真器和 MQTT 记录：start、status、stop
m10-05       网关                                72 小时浸泡：start、status、mark、abort
soak-report  你的电脑（仓库里）                  取回浸泡数据，生成报告
EOF
}

run_case() {
  local c="$1" script rc
  shift
  case "$c" in
    package | push | install | m10-02 | m10-03 | m7-08 | m8-04 | m8-10 | soak-sim | m10-05 | soak-report) ;;
    *) say "未知用例：$c"; list; exit 2 ;;
  esac
  script="$FIELD_DIR/$c.sh"
  bash "$script" "$@"
  rc=$?
  # 用例结束后的例行清理：只删不再使用的临时数据，不碰进行中的测试、日志和报告
  clean --quiet
  return "$rc"
}

as_root() {
  if [ "$(id -u)" -eq 0 ]; then "$@"; elif command -v sudo >/dev/null; then sudo "$@"; else return 1; fi
}

# 当前有没有正在运行的现场测试脚本（自己除外）
busy() {
  pgrep -f "(tools/field|$FIELD_DIR)/(install|m10-02|m10-03|m7-08|m8-04|m8-10|m10-05|push|soak-report)\.sh" 2>/dev/null |
    grep -v "^$$\$" >/dev/null
}

clean() {
  local quiet=0 logs=0 force=0 engine=0 all=0 a removed=0 d
  for a in "$@"; do
    case "$a" in
      --quiet) quiet=1 ;;
      --logs) logs=1 ;;
      --force) force=1 ;;
      --engine-data) engine=1 ;;
      --all) logs=1; force=1; engine=1; all=1 ;;
      *) say "未知选项：$a"; exit 2 ;;
    esac
  done
  done_() { [ "$quiet" = 1 ] || say "  已清理：$*"; removed=$((removed + 1)); }

  # 1. 中途被打断留下的临时目录、Python 缓存
  if ! busy; then
    for d in "${TMPDIR:-/tmp}"/octavia-field-*; do
      [ -e "$d" ] || continue
      as_root rm -rf "$d" 2>/dev/null || rm -rf "$d"
      done_ "临时目录 $d"
    done
  fi
  if [ -d "$FIELD_DIR/__pycache__" ]; then rm -rf "$FIELD_DIR/__pycache__"; done_ "Python 缓存"; fi

  # 2. 网关上（有 systemd 和 octavia 服务的 Linux）
  if [ "$(uname -s)" = Linux ] && command -v systemctl >/dev/null; then
    # M10-03 的看门狗覆盖：没有脚本在跑时还在，说明上次被打断了
    if [ -e "$SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf" ] && ! busy; then
      as_root rm -f "$SYSTEMD_DIR/octavia.service.d/zz-field-stall.conf"
      as_root rmdir "$SYSTEMD_DIR/octavia.service.d" 2>/dev/null
      as_root systemctl daemon-reload
      as_root systemctl restart octavia
      done_ "M10-03 遗留的看门狗覆盖（已恢复服务）"
    fi
    local soak_active=0
    systemctl is-active --quiet octavia-soak-driver 2>/dev/null && soak_active=1
    if [ "$soak_active" = 1 ] && [ "$force" = 1 ]; then
      as_root env FIELD_ENV="${FIELD_ENV:-$FIELD_DIR/field.env}" bash "$FIELD_DIR/m10-05.sh" abort >/dev/null
      soak_active=0
      done_ "进行中的浸泡（已停止）"
    fi
    # 防火墙规则只在浸泡进行中才需要
    if [ "$soak_active" = 0 ]; then
      if command -v nft >/dev/null && as_root nft list table inet octavia_field >/dev/null 2>&1; then
        as_root nft delete table inet octavia_field
        done_ "浸泡遗留的防火墙规则（nft）"
      fi
      if command -v iptables >/dev/null && as_root iptables -S OUTPUT 2>/dev/null | grep -q octavia-field; then
        as_root bash -c 'while r=$(iptables -S OUTPUT | grep -m1 octavia-field); do iptables ${r/-A /-D } || break; done'
        done_ "浸泡遗留的防火墙规则（iptables）"
      fi
      pkill -CONT -f plugins/octavia.storage.sqlite/ 2>/dev/null || true
      if pgrep -f "soak.sh monitor" >/dev/null 2>&1; then
        as_root pkill -f "soak.sh monitor"
        done_ "浸泡记录进程"
      fi
    fi
    # 等待重启后继续的测试（M10-02 第二阶段）、浸泡的状态：默认保留，--force 删除
    if [ "$force" = 1 ]; then
      for u in "$SYSTEMD_DIR"/octavia-field-*.service "$SYSTEMD_DIR/octavia-soak-driver.service"; do
        [ -e "$u" ] || continue
        as_root systemctl disable "$(basename "$u")" >/dev/null 2>&1
        as_root rm -f "$u"
        as_root systemctl daemon-reload
        done_ "测试用的 systemd 单元 $(basename "$u")"
      done
      if [ -d "$FIELD_STATE_ROOT" ]; then as_root rm -rf "$FIELD_STATE_ROOT"; done_ "测试状态 ${FIELD_STATE_ROOT}"; fi
      local soakdir
      soakdir=$(env_value SOAK_DIR)
      soakdir=${soakdir:-/root/soak}
      if as_root test -d "$soakdir"; then as_root rm -rf "$soakdir"; done_ "浸泡原始记录 $soakdir"; fi
    fi
    # 测试令牌：名字以 octavia-field- 开头、还没撤销的
    if command -v octavia >/dev/null && command -v python3 >/dev/null; then
      for t in $(as_root octavia --data-dir "$OCTAVIA_DATA" --json token list 2>/dev/null | python3 -c '
import json, sys
try:
    rows = json.load(sys.stdin)
except Exception:
    rows = []
print(" ".join(r["name"] for r in rows if r["name"].startswith("octavia-field-") and not r.get("revoked")))'); do
        if ! busy; then as_root octavia --data-dir "$OCTAVIA_DATA" token revoke "$t" >/dev/null && done_ "测试令牌 $t"; fi
      done
    fi
    # 仿真机：浸泡用的 Mosquitto 配置在记录进程停了之后就不需要了
    if [ -e "$MOSQUITTO_CONF_DIR/octavia-soak.conf" ] && ! systemctl is-active --quiet octavia-soak-mqttsub 2>/dev/null; then
      as_root rm -f "$MOSQUITTO_CONF_DIR/octavia-soak.conf"
      as_root systemctl restart mosquitto 2>/dev/null
      done_ "浸泡用的 Mosquitto 配置"
    fi
    if [ "$engine" = 1 ] && [ -x /opt/octavia/bin/octavia ]; then
      printf '\n>>> 卸载 Octavia 并删除 /var/lib/octavia 下的全部数据？(y/N) '
      read -r a </dev/tty || a=""
      if [ "$a" = y ] || [ "$a" = Y ]; then
        as_root /opt/octavia/bin/octavia service uninstall --purge
        as_root rm -rf /opt/octavia "$BIN_DIR/octavia"
        done_ "Octavia 安装和引擎数据"
      fi
    fi
  fi

  # 3. 你的电脑上：M7-08 被打断时留下的 SSH 隧道
  if ! busy && pgrep -f "ssh -N .*-L [0-9]*:127.0.0.1:7420" >/dev/null 2>&1; then
    pkill -f "ssh -N .*-L [0-9]*:127.0.0.1:7420"
    done_ "M7-08 遗留的 SSH 隧道"
  fi

  # 4. 日志和报告：只在 --logs 时删除
  if [ "$logs" = 1 ] && [ -d "$FIELD_DIR/logs" ]; then
    as_root rm -rf "$FIELD_DIR/logs" 2>/dev/null || rm -rf "$FIELD_DIR/logs"
    done_ "日志、报告和数据包（$FIELD_DIR/logs）"
  fi
  if [ "$quiet" = 0 ]; then
    [ "$removed" = 0 ] && say "没有需要清理的东西。"
    if [ "$logs" = 0 ] && [ -d "$FIELD_DIR/logs" ] && [ -n "$(ls -A "$FIELD_DIR/logs" 2>/dev/null)" ]; then
      say "保留的日志和报告（发给 Claude 之后可以用 verify.sh clean --logs 删除）："
      ls -1 "$FIELD_DIR/logs" | sed "s|^|  $FIELD_DIR/logs/|"
    fi
  fi
  # 5. 网关上 push.sh 拷过来的脚本目录（不是 git 仓库时才删）
  if [ "$all" = 1 ] && [ ! -d "$FIELD_DIR/.git" ] && [ ! -f "$FIELD_DIR/../../Cargo.toml" ]; then
    say "删除脚本目录 $FIELD_DIR"
    cd / && as_root rm -rf "$FIELD_DIR" 2>/dev/null
  fi
  return 0
}

case "${1:-}" in
  "" | -h | --help) sed -n '2,11p' "$0"; exit 0 ;;
  list) list ;;
  clean) shift; clean "$@" ;;
  *) run_case "$@" ;;
esac
