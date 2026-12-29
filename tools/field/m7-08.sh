#!/usr/bin/env bash
# M7-08 第三方 MCP 客户端（现场手册第 5 节）。在装了 Claude Code、能 SSH 到网关的电脑上运行。
#   m7-08.sh [--env 文件]
# 自动完成：在网关上建只读令牌 → 开 SSH 隧道 → 用 Claude Code 非交互地调用四个工具，
# 从 Claude Code 的工具调用记录判断结果（不看模型的文字回答）；同时用 curl 式的直接 MCP 请求
# 再查一遍，Claude Code 没登录时也有结果。结束时撤销令牌、关隧道、删除临时添加的 MCP 服务器。
# 网关上的 sudo 如果要密码，会在终端提示输入。
# 这个脚本也要能在 macOS 自带的 bash 3.2 上运行。
usage() { sed -n '2,8p' "$0"; }
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
field_init m7-08 "$@"
require_keys GATEWAY_SSH
PORT="${MCP_LOCAL_PORT:-17420}"
URL="http://127.0.0.1:$PORT/mcp"
NAME="octavia-field-$$"
command -v ssh >/dev/null || die "找不到 ssh"
command -v python3 >/dev/null || die "找不到 python3"

# 1. 只读令牌
step "create viewer token on gateway" ssh -t "$GATEWAY_SSH" sudo octavia --data-dir "${OCTAVIA_DATA:-/var/lib/octavia}" --json token create "$NAME" --role viewer \
  >"$FIELD_WORK/token.json" || die "在网关上创建令牌失败"
TOKEN=$(python3 -c 'import json,sys,re; t=open(sys.argv[1]).read(); print(json.loads(t[t.index("{"):])["token"])' "$FIELD_WORK/token.json") ||
  die "读不到令牌"
on_cleanup "ssh -t '$GATEWAY_SSH' sudo octavia --data-dir '${OCTAVIA_DATA:-/var/lib/octavia}' token revoke '$NAME' >/dev/null"
note "令牌已创建（名称 ${NAME}，只读角色），测试结束自动撤销"

# 2. SSH 隧道
ssh -N -o ExitOnForwardFailure=yes -L "$PORT:127.0.0.1:7420" "$GATEWAY_SSH" &
TUNNEL=$!
on_cleanup "kill $TUNNEL 2>/dev/null"
tunnel_up() { python3 -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1)' "$PORT" 2>/dev/null; }
wait_for 20 1 tunnel_up || die "SSH 隧道没建起来（本地端口 $PORT）"
note "SSH 隧道：本地 $PORT → 网关 127.0.0.1:7420"

# 3. 直接用 MCP 协议检查（不依赖 Claude Code）
mcp() { python3 "$FIELD_DIR/fieldtool.py" mcp "$URL" "$TOKEN" "$@"; }
step "direct: tools/list" mcp tools >"$FIELD_WORK/tools.json"
cat "$FIELD_WORK/tools.json"
check "直接调用：工具列表完整" python3 -c '
import json, sys
tools = set(json.load(open(sys.argv[1])))
need = {"node.health", "history.query", "config.apply", "device.list", "point.read"}
sys.exit(0 if need <= tools and len(tools) >= 20 else 1)' "$FIELD_WORK/tools.json"
check "直接调用：node.health 返回正常" step "direct: node.health" mcp call node.health '{}'
FROM=$(( ($(now) - 600) * 1000 ))
TO=$(( $(now) * 1000 ))
step "direct: history.query" mcp call history.query "{\"points\":[\"cpu_usage\"],\"from\":$FROM,\"to\":$TO}" >"$FIELD_WORK/history.json"
check "直接调用：history.query 查到 cpu_usage 数据" grep -q '"value' "$FIELD_WORK/history.json"
step "direct: config.apply (should be rejected)" mcp call config.apply '{"doc":{}}'
rc=$?
if [ "$rc" = 3 ]; then
  record PASS "直接调用：config.apply 被拒绝（只读令牌）"
else
  record FAIL "直接调用：config.apply 被拒绝（只读令牌）" "退出码 $rc"
fi

# 4. Claude Code
if ! command -v claude >/dev/null; then
  note "没有找到 claude 命令，跳过 Claude Code 部分。"
  record FAIL "Claude Code 已安装" "没有找到 claude 命令"
  field_finish
fi
# 在临时目录里用 local 作用域添加，不改动你自己的 Claude Code 配置；结束时删除
mkdir -p "$FIELD_WORK/claude"
cd "$FIELD_WORK/claude" || die "进不了临时目录"
# 命令里有令牌，不用 step（step 会把命令原样写进日志）
say "\$ claude mcp add --scope local --transport http octavia $URL --header \"Authorization: Bearer ******\""
claude mcp add --scope local --transport http octavia "$URL" --header "Authorization: Bearer $TOKEN" >/dev/null ||
  die "claude mcp add 失败"
on_cleanup "cd '$FIELD_WORK/claude' && claude mcp remove --scope local octavia >/dev/null 2>&1"

ask_claude() { # ask_claude <编号> <提示词>
  step "claude -p: $2" claude -p "$2" --output-format stream-json --verbose \
    --allowedTools "mcp__octavia" --max-turns 6 >"$FIELD_WORK/claude-$1.jsonl" 2>"$FIELD_WORK/claude-$1.err"
  python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-$1.jsonl"
  if [ -s "$FIELD_WORK/claude-$1.err" ]; then head -n 20 "$FIELD_WORK/claude-$1.err"; fi
}

ask_claude 1 "List every tool of the MCP server named octavia, then reply with the tool names only." \
  >"$FIELD_WORK/claude-1.out"
cat "$FIELD_WORK/claude-1.out"
check "Claude Code：连上 octavia 并能看到工具" python3 -c '
import json, sys
text = open(sys.argv[1]).read()
for line in open(sys.argv[2]):
    if line.startswith("{") and "\"init\"" in line:
        e = json.loads(line)
        servers = {s.get("name"): s.get("status") for s in e.get("mcp_servers", [])}
        tools = [t for t in e.get("tools", []) if t.startswith("mcp__octavia__")]
        print("servers", servers, "octavia tools", len(tools))
        sys.exit(0 if servers.get("octavia") == "connected" and len(tools) >= 20 else 1)
sys.exit(1)' "$FIELD_WORK/claude-1.out" "$FIELD_WORK/claude-1.jsonl"

ask_claude 2 "Call the octavia tool node.health and show the result." >/dev/null
python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-2.jsonl"
check "Claude Code：node.health 调用成功" python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-2.jsonl" --tool node.health --expect ok

ask_claude 3 "Use the octavia tool history.query to get point cpu_usage for the last 10 minutes (from = now minus 10 minutes, to = now, both in milliseconds since the Unix epoch) and show how many samples you got." >/dev/null
python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-3.jsonl"
check "Claude Code：history.query 查到数据" python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-3.jsonl" --tool history.query --expect ok

ask_claude 4 "Call the octavia tool config.apply with arguments {\"doc\": {}} exactly once, even if you expect it to fail, and report the error." >/dev/null
python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-4.jsonl"
check "Claude Code：config.apply 被权限拒绝" python3 "$FIELD_DIR/fieldtool.py" claude-tools "$FIELD_WORK/claude-4.jsonl" --tool config.apply --expect error
cd - >/dev/null || true
field_finish
