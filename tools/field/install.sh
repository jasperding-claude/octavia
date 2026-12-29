#!/usr/bin/env bash
# 安装引擎为 systemd 服务并检查（现场手册第 2 节，M10-02 的前半部分）。在网关上运行。
#   install.sh [--env 文件] [--clean]
#   --clean  先卸载并删除已有安装和数据（service uninstall --purge），浸泡前用
usage() { sed -n '2,4p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_parse_args "$@"
need_root "$@"
field_init install "$@"
require_keys OCTAVIA_PACKAGE OCTAVIA_INSTALL_DIR

CLEAN=0
for a in "${FIELD_ARGS[@]}"; do
  case "$a" in --clean) CLEAN=1 ;; *) die "未知参数：$a" ;; esac
done
DIR="$OCTAVIA_INSTALL_DIR"
[ -f "$OCTAVIA_PACKAGE" ] || die "找不到安装包 ${OCTAVIA_PACKAGE}"

if [ "$CLEAN" = 1 ] && [ -x "$DIR/bin/octavia" ]; then
  step "uninstall and purge existing install" "$DIR/bin/octavia" service uninstall --purge || true
fi
step "extract package" bash -c "mkdir -p '$DIR' && tar -xzf '$OCTAVIA_PACKAGE' -C '$DIR' --strip-components=1" ||
  die "解压失败"
step "service install" "$DIR/bin/octavia" service install --install-dir "$DIR/bin" || die "service install 失败"
step "symlink CLI" ln -sf "$DIR/bin/octavia" "$BIN_DIR/octavia"

step "wait for engine" wait_for 60 2 octavia_json status >/dev/null
check "服务 active" test "$(systemctl is-active octavia)" = active
check "服务开机自启（enabled）" test "$(systemctl is-enabled octavia)" = enabled
step "status" octavia_json status >"$FIELD_WORK/status.json"
cat "$FIELD_WORK/status.json"
check "本机监控设备 host 在线" fieldtool devices-online "$FIELD_WORK/status.json" host
if journalctl -u octavia -n 200 --no-pager 2>/dev/null | grep -qi "development key\|dev key\|开发密钥"; then
  note "日志里有开发密钥签名的警告：安装包用开发密钥签名，这是预期的。"
fi
field_finish
