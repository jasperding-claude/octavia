#!/usr/bin/env bash
# 取回浸泡数据并生成报告（现场手册 7.4 节）。在你的电脑上、仓库目录里运行。
#   soak-report.sh [--env 文件] [--tarball <已下载的包>]
# 从网关取最新的 m10-05-*.tar.gz，从仿真机取 sim-start.txt，从 MQTT 服务器取 mqtt-sim00.log，
# 运行 tools/soak/report.py，生成 logs/soak-report-<时间>.md。解压出来的临时数据用完即删，
# 只留报告和数据包（两个都发给 Claude）。
# 这个脚本也要能在 macOS 自带的 bash 3.2 上运行。
usage() { sed -n '2,7p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_init soak-report "$@"
REPO=$(cd "$FIELD_DIR/../.." && pwd)
DEST="${GATEWAY_DIR:-octavia-field}"
TARBALL=""
set -- "${FIELD_ARGS[@]}"
while [ $# -gt 0 ]; do
  case "$1" in
    --tarball) TARBALL="$2"; shift 2 ;;
    *) die "未知参数：$1" ;;
  esac
done
LOGDIR=$(dirname "$FIELD_LOG")

if [ -z "$TARBALL" ]; then
  require_keys GATEWAY_SSH
  remote=$(ssh "$GATEWAY_SSH" "ls -t $DEST/logs/m10-05-*.tar.gz 2>/dev/null | head -n 1")
  [ -n "$remote" ] || die "网关上 $DEST/logs/ 里没有 m10-05-*.tar.gz（浸泡还没结束？）"
  TARBALL="$LOGDIR/$(basename "$remote")"
  step "fetch soak data" scp "$GATEWAY_SSH:$remote" "$TARBALL" || die "取数据失败"
fi
keep "$TARBALL"
step "unpack" tar -xzf "$TARBALL" -C "$FIELD_WORK" || die "解压失败"
SOAK=$(find "$FIELD_WORK" -maxdepth 2 -name times.env -exec dirname {} \; | head -n 1)
[ -n "$SOAK" ] || die "数据包里没有 times.env"
start=$(sed -n 's/^start=//p' "$SOAK/times.env")
end=$(sed -n 's/^end=//p' "$SOAK/times.env")

fetch() { # fetch <ssh 目标> <远程文件> <本地文件>
  [ -n "$1" ] || return 1
  scp "$1:$2" "$3"
}
SIM_FROM="${SIM_SSH:-}"
SIM_REPO="${SIM_REPO_DIR:-octavia}"
MQTT_REPO="${MQTT_REPO_DIR:-$SIM_REPO}"
if ! fetch "$SIM_FROM" "$SIM_REPO/tools/field/logs/sim-start.txt" "$FIELD_WORK/sim-start.txt" 2>/dev/null; then
  ask "取不到仿真机上的 sim-start.txt。请输入 modbus-sim 的启动时间（unix 秒，在仿真机的 soak-sim 日志里）：" || true
  echo "$ANSWER" >"$FIELD_WORK/sim-start.txt"
fi
SIM_START=$(cat "$FIELD_WORK/sim-start.txt")
MQTT_FROM="${MQTT_SSH:-${SIM_SSH:-}}"
MQTT_ARGS=""
if fetch "$MQTT_FROM" "$MQTT_REPO/tools/field/logs/mqtt-sim00.log" "$FIELD_WORK/mqtt-sim00.log" 2>/dev/null; then
  MQTT_ARGS="--mqtt-log $FIELD_WORK/mqtt-sim00.log"
else
  note "取不到 mqtt-sim00.log，报告里不检查 MQTT 补发（GATE-05 的 MQTT 部分）"
fi
REPORT="$LOGDIR/soak-report-$(date -u +%Y%m%d-%H%M%S).md"
# shellcheck disable=SC2086
step "report.py" python3 "$REPO/tools/soak/report.py" "$SOAK" --start "$start" --end "$end" \
  --sim-start "$SIM_START" --p99-ms "${SOAK_P99_MS:-60}" $MQTT_ARGS >"$REPORT" || record FAIL "生成报告" "report.py 出错"
keep "$REPORT"
sed -n '1,30p' "$REPORT"
check "报告已生成" test -s "$REPORT"
if grep -E '^\| GATE-0[1-8]' "$REPORT" | grep -q '需人工判断'; then
  note "报告里有需要人工判断的 GATE 项（见报告），请按现场手册 7.4 节的表处理"
  MANUAL_PENDING=$((MANUAL_PENDING + 1))
fi
check "报告里 GATE 全部通过" bash -c "grep -qE '^\\| GATE-0[1-8]' '$REPORT' && ! grep -E '^\\| GATE-0[1-8]' '$REPORT' | grep -qiE 'fail|未通过|✗'"
field_finish
