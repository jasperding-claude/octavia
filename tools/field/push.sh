#!/usr/bin/env bash
# 把现场测试脚本拷到网关（在你的电脑上、仓库目录里运行）。
#   push.sh [--env 文件] [--package <本机上的安装包>] [--soak]
# 拷贝 tools/field、tools/soak 和 field.env 到网关的 GATEWAY_DIR（默认 ~/octavia-field），网关上不需要仓库。
#   --package  顺便把安装包拷过去，网关上的 OCTAVIA_PACKAGE 自动指向它
#   --soak     先用 cargo xtask soak-config 按 field.env 生成浸泡配置 soak.yaml 和 soak-extra.yaml 一起拷过去
# 这个脚本也要能在 macOS 自带的 bash 3.2 上运行。
usage() { sed -n '2,7p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_init push "$@"
require_keys GATEWAY_SSH
DEST="${GATEWAY_DIR:-octavia-field}"
# 网关上的绝对路径（sudo 下 $HOME 会变成 /root，所以不用 ~）
case "$DEST" in /*) ;; *) DEST="$(ssh "$GATEWAY_SSH" 'cd && pwd')/$DEST" || die "连不上网关 $GATEWAY_SSH" ;; esac
REPO=$(cd "$FIELD_DIR/../.." && pwd)
PACKAGE=""
SOAK=0
set -- "${FIELD_ARGS[@]}"
while [ $# -gt 0 ]; do
  case "$1" in
    --package) PACKAGE="$2"; shift 2 ;;
    --soak) SOAK=1; shift ;;
    *) die "未知参数：$1" ;;
  esac
done

# 网关上的目录结构：<GATEWAY_DIR>/*.sh、fieldtool.py、field.env，soak/ 下放 soak.sh、report.py 和浸泡配置
STAGE="$FIELD_WORK/octavia-field"
mkdir -p "$STAGE/soak"
# 只拷脚本和配置，不拷本机的日志
for f in "$FIELD_DIR"/*.sh "$FIELD_DIR"/*.py "$FIELD_DIR"/field.env.example "$FIELD_ENV"; do
  [ -f "$f" ] && cp "$f" "$STAGE/"
done
[ "$(basename "$FIELD_ENV")" = field.env ] || cp "$FIELD_ENV" "$STAGE/field.env"
cp "$REPO/tools/soak/soak.sh" "$REPO/tools/soak/report.py" "$STAGE/soak/"
git -C "$REPO" rev-parse --short HEAD >"$STAGE/VERSION" 2>/dev/null || echo unknown >"$STAGE/VERSION"

if [ -n "$PACKAGE" ]; then
  [ -f "$PACKAGE" ] || die "找不到安装包 $PACKAGE"
  cp "$PACKAGE" "$STAGE/"
  # 网关上的配置指向拷过去的安装包
  echo "OCTAVIA_PACKAGE=$DEST/$(basename "$PACKAGE")" >>"$STAGE/field.env"
  note "安装包也会拷过去：$(basename "$PACKAGE")"
fi

if [ "$SOAK" = 1 ]; then
  require_keys SIM_HOST MQTT_HOST
  set -- --sim-host "$SIM_HOST" --mqtt "tcp://$MQTT_HOST:${MQTT_PORT:-1883}" --retention "${SOAK_RETENTION:-1d}"
  [ -n "${SOAK_STORE_EVERY:-}" ] && set -- "$@" --store-every "$SOAK_STORE_EVERY"
  if [ -n "${PLC_HOST:-}" ]; then
    set -- "$@" --plc-host "$PLC_HOST" --plc-port "${PLC_PORT:-502}" --plc-unit "${PLC_UNIT_ID:-1}"
    for p in $PLC_POINTS; do set -- "$@" --plc-point "$p"; done
  fi
  step "soak-config" bash -c 'cd "$0" && shift && cargo xtask soak-config "$@"' "$REPO" "$@" --out "$STAGE/soak/soak.yaml" ||
    die "生成 soak.yaml 失败"
  step "soak-config (extra device)" bash -c 'cd "$0" && shift && cargo xtask soak-config "$@"' "$REPO" "$@" --extra-device --out "$STAGE/soak/soak-extra.yaml" ||
    die "生成 soak-extra.yaml 失败"
fi

step "copy to $GATEWAY_SSH:$DEST" bash -c "tar -C '$STAGE' -czf - . | ssh '$GATEWAY_SSH' 'mkdir -p \"$DEST\" && tar -C \"$DEST\" -xzf -'" ||
  die "拷贝失败"
check "网关上脚本就绪" ssh "$GATEWAY_SSH" "test -x '$DEST/verify.sh' && test -f '$DEST/field.env' && test -f '$DEST/soak/soak.sh'"
say ""
say "已拷到网关。在网关上运行：cd $DEST && sudo ./verify.sh <用例>"
field_finish
