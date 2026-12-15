"""Minimal MCP Streamable HTTP client for the PoC (stdlib only).
Usage: python3 bench/mcp_call.py TOOL '{"arg": 1}'  |  python3 bench/mcp_call.py --list"""
import json, sys, urllib.request

URL = "http://127.0.0.1:8730/mcp"
HDR = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}

def post(body, session=None):
    h = dict(HDR)
    if session:
        h["Mcp-Session-Id"] = session
    req = urllib.request.Request(URL, data=json.dumps(body).encode(), headers=h)
    with urllib.request.urlopen(req, timeout=30) as r:
        sid = r.headers.get("Mcp-Session-Id") or session
        raw = r.read().decode()
    msgs = []
    if raw.lstrip().startswith("{"):
        msgs.append(json.loads(raw))
    else:
        for line in raw.splitlines():
            if line.startswith("data:") and line[5:].strip():
                msgs.append(json.loads(line[5:]))
    return sid, msgs

def call(tool=None, args=None):
    sid, _ = post({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "octavia-poc", "version": "0.1"}}})
    post({"jsonrpc": "2.0", "method": "notifications/initialized"}, sid)
    if tool is None:
        _, m = post({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, sid)
        return [t["name"] for t in m[-1]["result"]["tools"]]
    _, m = post({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": tool, "arguments": args or {}}}, sid)
    res = m[-1]
    if "error" in res:
        return res["error"]
    return json.loads(res["result"]["content"][0]["text"])

if __name__ == "__main__":
    if sys.argv[1] == "--list":
        print(call())
    else:
        print(json.dumps(call(sys.argv[1], json.loads(sys.argv[2]) if len(sys.argv) > 2 else {}), ensure_ascii=False, indent=1))
