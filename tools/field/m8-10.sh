#!/usr/bin/env bash
# M8-10 真实 Modbus TCP PLC 与 OPC UA 服务器（现场手册 6.2 节）。在网关上运行。
#   m8-10.sh [--env 文件] [--keep-config] [--only plc|opcua]
# field.env 里填了 PLC_HOST 就测 PLC，填了 OPCUA_ENDPOINT 就测 OPC UA，两个同时跑 M8_DURATION（默认 1 小时）。
# 抽查：PLC 由脚本用独立的 Modbus TCP 读取同一个寄存器自动对比；OPC UA 在 FIELD_PIP=1 时用 asyncua
# 独立读取，否则请你输入 UaExpert 等客户端里看到的数值。使用加密时，服务器证书的指纹会显示出来请你确认，
# 引擎客户端证书的位置和指纹也会显示，请在服务器上信任它。结束时回滚到测试前的配置。
usage() { sed -n '2,8p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
# shellcheck source=m8lib.sh
. "$(dirname "$0")/m8lib.sh"
field_parse_args "$@"
need_root "$@"
field_init m8-10 "$@"
ONLY=""
set -- "${FIELD_ARGS[@]}"
while [ $# -gt 0 ]; do
  case "$1" in
    --keep-config) M8_KEEP_CONFIG=1; shift ;;
    --only) ONLY="$2"; shift 2 ;;
    *) die "未知参数：$1" ;;
  esac
done
svc_active || die "服务没有在运行，先运行 install.sh"
kinds=""
if [ -n "${PLC_HOST:-}" ] && [ "$ONLY" != opcua ]; then
  require_keys PLC_POINTS
  check "PLC ${PLC_HOST}:${PLC_PORT:-502} 网络可达" python3 -c 'import socket,sys; socket.create_connection((sys.argv[1], int(sys.argv[2])), 3)' "$PLC_HOST" "${PLC_PORT:-502}"
  kinds="$kinds plc"
fi
if [ -n "${OPCUA_ENDPOINT:-}" ] && [ "$ONLY" != plc ]; then
  require_keys OPCUA_POINTS
  kinds="$kinds opcua"
  if [ "${FIELD_PIP:-0}" = 1 ]; then
    # 临时虚拟环境，测试结束删除
    if step "install asyncua into a temporary venv" bash -c "python3 -m venv '$FIELD_WORK/venv' && '$FIELD_WORK/venv/bin/pip' install -q asyncua"; then
      M8_ASYNCUA="$FIELD_WORK/venv/bin/python3"
    else
      note "asyncua 装不上，OPC UA 抽查改为人工输入"
    fi
  fi
fi
[ -n "$kinds" ] || die "field.env 里 PLC_HOST 和 OPCUA_ENDPOINT 都没填"
# shellcheck disable=SC2086
m8_run $kinds
field_finish
