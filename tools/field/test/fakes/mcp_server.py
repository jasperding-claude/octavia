#!/usr/bin/env python3
"""Fake MCP streamable-HTTP endpoint for the M7-08 self-test (stands in for the SSH tunnel).

Tokens and roles come from the fake octavia state ($FAKE_STATE/state.json).
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

TOOLS = [
    "node.health", "node.info", "config.get", "config.history", "config.diff", "config.validate",
    "config.apply", "config.rollback", "device.list", "device.get", "point.list", "point.read",
    "point.write", "history.query", "events.query", "alarm.list", "alarm.ack", "alarm.shelve",
    "alarm.unshelve", "plugin.list", "plugin.restart", "processor.reload", "simulator.inject_fault",
    "token.list", "token.create", "token.revoke",
]
WRITE = {"config.apply", "config.rollback", "point.write", "plugin.restart", "processor.reload", "token.create", "token.revoke"}


def role_of(token):
    with open(os.path.join(os.environ["FAKE_STATE"], "state.json")) as f:
        for t in json.load(f)["tokens"].values():
            if t.get("token") == token and not t.get("revoked"):
                return t["role"]
    return None


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        role = role_of(self.headers.get("Authorization", "").removeprefix("Bearer "))
        if role is None:
            self.send_response(401)
            self.end_headers()
            return
        if "id" not in body:
            self.send_response(202)
            self.end_headers()
            return
        method = body["method"]
        if method == "initialize":
            result = {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "fake"}}
        elif method == "tools/list":
            result = {"tools": [{"name": t} for t in TOOLS]}
        else:
            name = body["params"]["name"]
            if name in WRITE and role == "viewer":
                result = {"content": [{"type": "text", "text": "insufficient role: requires Engineer"}], "isError": True}
            elif name == "history.query":
                result = {"content": [{"type": "text", "text": json.dumps([{"point": "cpu_usage", "value": 1.0, "quality": 0, "ts": 1}])}]}
            else:
                result = {"content": [{"type": "text", "text": json.dumps({"ok": True})}]}
        data = json.dumps({"jsonrpc": "2.0", "id": body["id"], "result": result}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Mcp-Session-Id", "fake-session")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


HTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
