#!/usr/bin/env bash
# M8-04 Modbus RTU（现场手册 6.1 节）。在网关上运行，接好 RS-485 转换器和仪表，field.env 里填好 RTU_*。
#   m8-04.sh [--env 文件] [--keep-config]
# 自动完成：让服务用户能访问串口 → 把 RTU 通道加进当前配置并应用 → 连续运行 M8_DURATION（默认 1 小时）
# → 在第 10%、50%、90% 时抽查（脚本显示引擎读数，请你输入仪表面板上的数值）→ 检查 failures 为 0、
# 每秒一条且全部 Good → 回滚到测试前的配置（--keep-config 则保留）。
usage() { sed -n '2,7p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
# shellcheck source=m8lib.sh
. "$(dirname "$0")/m8lib.sh"
field_parse_args "$@"
need_root "$@"
field_init m8-04 "$@"
require_keys RTU_PORT RTU_POINTS
for a in "${FIELD_ARGS[@]}"; do
  case "$a" in --keep-config) M8_KEEP_CONFIG=1 ;; *) die "未知参数：$a" ;; esac
done
svc_active || die "服务没有在运行，先运行 install.sh"
[ -e "$RTU_PORT" ] || die "找不到串口 ${RTU_PORT}。插上转换器后用 ls /dev/ttyUSB* /dev/ttyS* 确认名称"
user=$(unit_prop User)
user=${user:-octavia}
if ! id -nG "$user" | grep -qw dialout; then
  step "add $user to dialout" usermod -aG dialout "$user"
  step "restart service" systemctl restart octavia
  step "wait for engine API" wait_for 60 2 octavia_json status >/dev/null
fi
check "服务用户 $user 能访问串口（dialout 组）" bash -c "id -nG '$user' | grep -qw dialout"
m8_run rtu
field_finish
