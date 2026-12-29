#!/usr/bin/env python3
"""Helpers for the phase 1 field scripts (tools/field/*.sh). Standard library only.

Subcommands (all print JSON or a plain value; exit 0 = ok, 1 = check failed, 2 = usage):
  channel {rtu,plc,opcua}            build a config channel from field.env variables
  merge CURRENT OUT CHANNEL...       add or replace channels in `octavia --json config get` output
  check-history FILE --interval S --from MS --to MS
                                     one sample per interval, all quality 0
  device FILE                        print state and failure count from `device get`
  devices-online FILE ID...          every listed device Online in `status`
  modbus-read --host H --address A --type T [--port --unit --word-order]
                                     read a register independently of the engine
  compare A B --tolerance REL        numbers equal within a relative tolerance
  mcp URL TOKEN tools|call NAME [ARGS_JSON]
                                     minimal MCP streamable-HTTP client
  claude-tools FILE                  tool calls and results from `claude -p --output-format stream-json`
  fingerprint FILE                   SHA-1 and SHA-256 of a DER or PEM certificate
  opcua-read ENDPOINT NODE           read one node with asyncua (if installed)
"""
import argparse
import base64
import hashlib
import json
import os
import re
import socket
import struct
import sys
import urllib.request

PROTOCOL_VERSION = "2025-11-25"


# ---------- config ----------


def parse_points(spec, type_last=True):
    """'id:addr:type id2:addr2:type2' -> [(id, addr, type)]; the address may contain ':'."""
    points = []
    for item in (spec or "").split():
        pid, rest = item.split(":", 1)
        addr, typ = rest.rsplit(":", 1)
        if not pid or not addr or not typ:
            raise ValueError(f"bad point {item!r}, expected id:address:type")
        points.append((pid, addr, typ))
    return points


def modbus_points(spec):
    return [
        {"id": pid, "name": pid, "address": addr, "type": typ, "scan": "fast"}
        for pid, addr, typ in parse_points(spec)
    ]


def channel(kind, env):
    if kind == "rtu":
        params = {
            "mode": "rtu",
            "port": env["RTU_PORT"],
            "baud": int(env.get("RTU_BAUD") or 9600),
            "parity": env.get("RTU_PARITY") or "none",
            "dataBits": int(env.get("RTU_DATA_BITS") or 8),
            "stopBits": int(env.get("RTU_STOP_BITS") or 1),
            "unitId": int(env.get("RTU_UNIT_ID") or 1),
            "timeoutMs": int(env.get("RTU_TIMEOUT_MS") or 1000),
            "wordOrder": env.get("RTU_WORD_ORDER") or "big",
        }
        return {
            "id": "field-rtu",
            "driver": "octavia.driver.modbus",
            "devices": [
                {
                    "id": "rtu01",
                    "params": params,
                    "scanGroups": {"fast": "1s"},
                    "points": modbus_points(env["RTU_POINTS"]),
                }
            ],
        }
    if kind == "plc":
        params = {
            "mode": "tcp",
            "host": env["PLC_HOST"],
            "port": int(env.get("PLC_PORT") or 502),
            "unitId": int(env.get("PLC_UNIT_ID") or 1),
            "timeoutMs": 1000,
            "wordOrder": env.get("PLC_WORD_ORDER") or "big",
        }
        return {
            "id": "field-plc",
            "driver": "octavia.driver.modbus",
            "devices": [
                {
                    "id": "plc01",
                    "params": params,
                    "scanGroups": {"fast": "1s"},
                    "points": modbus_points(env["PLC_POINTS"]),
                }
            ],
        }
    if kind == "opcua":
        params = {
            "endpoint": env["OPCUA_ENDPOINT"],
            "securityPolicy": env.get("OPCUA_SECURITY_POLICY") or "None",
            "securityMode": env.get("OPCUA_SECURITY_MODE") or "None",
            "mode": "subscribe",
        }
        if env.get("OPCUA_USERNAME"):
            params["auth"] = {
                "username": env["OPCUA_USERNAME"],
                "password": env.get("OPCUA_PASSWORD", ""),
            }
        points = [
            {"id": pid, "name": pid, "address": addr, "type": typ, "scan": "fast"}
            for pid, addr, typ in parse_points(env["OPCUA_POINTS"])
        ]
        return {
            "id": "field-opcua",
            "driver": "octavia.driver.opcua",
            "devices": [
                {"id": "ua01", "params": params, "scanGroups": {"fast": "1s"}, "points": points}
            ],
        }
    raise ValueError(f"unknown channel kind {kind}")


def merge(current, channels):
    """Return the config document with `channels` added (same id replaced), rest unchanged."""
    doc = current["doc"] if "doc" in current else current
    doc = json.loads(json.dumps(doc))
    ids = {c["id"] for c in channels}
    doc["channels"] = [c for c in doc.get("channels", []) if c.get("id") not in ids] + channels
    return doc


# ---------- checks ----------


def check_history(rows, interval_s, from_ms, to_ms):
    """Expect one sample per interval over [from, to] and all quality 0.

    The first and last interval may be cut by the window edges, so the expected
    count is window/interval with one sample of slack, and the largest gap
    between consecutive samples must stay below 1.5 intervals.
    """
    samples = sorted(r["ts"] for r in rows if r.get("ts") is not None)
    bad = [r for r in rows if r.get("quality") not in (0, None)]
    if interval_s <= 0:
        # Subscriptions (OPC UA) only report changes: check quality only.
        return {"ok": bool(samples) and not bad, "samples": len(samples), "bad_quality": len(bad)}
    expected = (to_ms - from_ms) / (interval_s * 1000.0)
    gaps = [b - a for a, b in zip(samples, samples[1:])]
    max_gap = max(gaps) if gaps else None
    ok = (
        len(samples) >= expected - 1
        and not bad
        and max_gap is not None
        and max_gap <= 1.5 * interval_s * 1000
    )
    return {
        "ok": ok,
        "samples": len(samples),
        "expected": round(expected),
        "bad_quality": len(bad),
        "max_gap_ms": max_gap,
    }


def device_summary(dev):
    total = (dev.get("stats") or {}).get("total") or {}
    return {
        "state": (dev.get("stats") or {}).get("state"),
        "failures": total.get("failures"),
        "reads": total.get("reads"),
        "last_error": total.get("last_error"),
    }


def devices_online(status, ids):
    devices = ((status.get("stats") or {}).get("devices")) or {}
    return {i: (devices.get(i) or {}).get("state") for i in ids}


def close_enough(a, b, rel):
    a, b = float(a), float(b)
    if a == b:
        return True
    return abs(a - b) <= rel * max(abs(a), abs(b))


# ---------- Modbus TCP (independent reader) ----------

WORDS = {"int16": 1, "uint16": 1, "int32": 2, "uint32": 2, "float32": 2, "int64": 4, "uint64": 4, "float64": 4}


def parse_address(addr):
    """'40001' or '400001' -> (function, offset). 3xxxx = input registers, 4xxxx = holding."""
    addr = addr.split(".")[0]
    if not addr.isdigit() or addr[0] not in "34" or len(addr) < 5:
        raise ValueError(f"unsupported register address {addr!r}")
    return (4 if addr[0] == "3" else 3), int(addr[1:]) - 1


def decode(words, typ, word_order="big"):
    if word_order == "little":
        words = list(reversed(words))
    raw = b"".join(struct.pack(">H", w) for w in words)
    fmt = {
        "int16": ">h",
        "uint16": ">H",
        "int32": ">i",
        "uint32": ">I",
        "float32": ">f",
        "int64": ">q",
        "uint64": ">Q",
        "float64": ">d",
    }[typ]
    return struct.unpack(fmt, raw)[0]


def modbus_read(host, port, unit, address, typ, word_order="big", timeout=3.0):
    function, offset = parse_address(address)
    count = WORDS[typ]
    pdu = struct.pack(">BHH", function, offset, count)
    adu = struct.pack(">HHHB", 1, 0, len(pdu) + 1, unit) + pdu
    with socket.create_connection((host, port), timeout=timeout) as s:
        s.sendall(adu)
        head = _recv(s, 7)
        _, _, length, _ = struct.unpack(">HHHB", head)
        body = _recv(s, length - 1)
    if body[0] & 0x80:
        raise RuntimeError(f"Modbus exception code {body[1]}")
    n = body[1]
    words = list(struct.unpack(f">{n // 2}H", body[2 : 2 + n]))
    return decode(words, typ, word_order)


def _recv(s, n):
    data = b""
    while len(data) < n:
        chunk = s.recv(n - len(data))
        if not chunk:
            raise RuntimeError("connection closed")
        data += chunk
    return data


# ---------- MCP client ----------


class Mcp:
    def __init__(self, url, token):
        self.url, self.token, self.session, self.next_id = url, token, None, 1

    def _post(self, message):
        headers = {
            "Authorization": f"Bearer {self.token}",
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
        }
        if self.session:
            headers["Mcp-Session-Id"] = self.session
            headers["MCP-Protocol-Version"] = PROTOCOL_VERSION
        req = urllib.request.Request(self.url, json.dumps(message).encode(), headers, method="POST")
        with urllib.request.urlopen(req, timeout=30) as resp:
            self.session = resp.headers.get("Mcp-Session-Id") or self.session
            body = resp.read().decode()
            kind = resp.headers.get("Content-Type", "")
        if "id" not in message:
            return None
        if kind.startswith("text/event-stream"):
            for line in body.splitlines():
                if line.startswith("data:"):
                    data = json.loads(line[5:].strip() or "null")
                    if isinstance(data, dict) and data.get("id") == message["id"]:
                        return data
            raise RuntimeError("no response in event stream")
        return json.loads(body)

    def request(self, method, params=None):
        message = {"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params or {}}
        self.next_id += 1
        return self._post(message)

    def connect(self):
        self.request(
            "initialize",
            {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "octavia-field", "version": "1"},
            },
        )
        self._post({"jsonrpc": "2.0", "method": "notifications/initialized"})


def mcp_main(args):
    client = Mcp(args.url, args.token)
    client.connect()
    if args.action == "tools":
        resp = client.request("tools/list")
        names = sorted(t["name"] for t in resp["result"]["tools"])
        print(json.dumps(names))
        return 0
    resp = client.request("tools/call", {"name": args.name, "arguments": json.loads(args.arguments or "{}")})
    print(json.dumps(resp))
    if "error" in resp or resp.get("result", {}).get("isError"):
        return 3
    return 0


# ---------- Claude Code stream-json ----------


def claude_tools(lines):
    """[(tool name, ok, text)] from Claude Code's stream-json events, in call order."""
    calls, results = [], {}
    for line in lines:
        line = line.strip()
        if not line.startswith("{"):
            continue
        event = json.loads(line)
        content = (event.get("message") or {}).get("content")
        if not isinstance(content, list):
            continue
        for part in content:
            if part.get("type") == "tool_use":
                calls.append((part.get("id"), part.get("name")))
            elif part.get("type") == "tool_result":
                text = part.get("content")
                if isinstance(text, list):
                    text = " ".join(p.get("text", "") for p in text if isinstance(p, dict))
                results[part.get("tool_use_id")] = (not part.get("is_error"), str(text or ""))
    return [(name, *results.get(cid, (False, "no result"))) for cid, name in calls]


def tool_matches(claude_name, tool):
    """Claude Code names MCP tools mcp__<server>__<tool>, with characters outside [A-Za-z0-9_-] replaced."""
    norm = re.sub(r"[^A-Za-z0-9_-]", "_", tool)
    return claude_name.endswith("__" + norm) or claude_name.endswith("__" + tool)


# ---------- certificates and OPC UA ----------


def fingerprint(path):
    data = open(path, "rb").read()
    if b"-----BEGIN" in data:
        b64 = b"".join(l for l in data.splitlines() if l and not l.startswith(b"-----"))
        data = base64.b64decode(b64)
    return {
        "sha1": hashlib.sha1(data).hexdigest(),
        "sha256": hashlib.sha256(data).hexdigest(),
    }


def opcua_read(endpoint, node, username=None, password=None):
    try:
        from asyncua.sync import Client  # type: ignore
    except ImportError:
        raise SystemExit("asyncua not installed")
    client = Client(endpoint)
    if username:
        client.set_user(username)
        client.set_password(password or "")
    client.connect()
    try:
        return client.get_node(node).read_value()
    finally:
        client.disconnect()


# ---------- CLI ----------


def load(path):
    with open(path) as f:
        return json.load(f)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("channel")
    c.add_argument("kind", choices=["rtu", "plc", "opcua"])
    m = sub.add_parser("merge")
    m.add_argument("current")
    m.add_argument("out")
    m.add_argument("channels", nargs="+")
    h = sub.add_parser("check-history")
    h.add_argument("file")
    h.add_argument("--interval", type=float, required=True)
    h.add_argument("--from", dest="from_ms", type=int, required=True)
    h.add_argument("--to", dest="to_ms", type=int, required=True)
    d = sub.add_parser("device")
    d.add_argument("file")
    o = sub.add_parser("devices-online")
    o.add_argument("file")
    o.add_argument("ids", nargs="+")
    r = sub.add_parser("modbus-read")
    r.add_argument("--host", required=True)
    r.add_argument("--port", type=int, default=502)
    r.add_argument("--unit", type=int, default=1)
    r.add_argument("--address", required=True)
    r.add_argument("--type", required=True, choices=sorted(WORDS))
    r.add_argument("--word-order", default="big", choices=["big", "little"])
    cmp_ = sub.add_parser("compare")
    cmp_.add_argument("a")
    cmp_.add_argument("b")
    cmp_.add_argument("--tolerance", type=float, default=1e-4)
    mc = sub.add_parser("mcp")
    mc.add_argument("url")
    mc.add_argument("token")
    mc.add_argument("action", choices=["tools", "call"])
    mc.add_argument("name", nargs="?")
    mc.add_argument("arguments", nargs="?")
    ct = sub.add_parser("claude-tools")
    ct.add_argument("file")
    ct.add_argument("--tool")
    ct.add_argument("--expect", choices=["ok", "error"])
    fp = sub.add_parser("fingerprint")
    fp.add_argument("file")
    ou = sub.add_parser("opcua-read")
    ou.add_argument("endpoint")
    ou.add_argument("node")
    a = p.parse_args(argv)

    if a.cmd == "channel":
        print(json.dumps(channel(a.kind, os.environ)))
    elif a.cmd == "merge":
        doc = merge(load(a.current), [load(f) for f in a.channels])
        with open(a.out, "w") as f:
            json.dump(doc, f, indent=1)
    elif a.cmd == "check-history":
        result = check_history(load(a.file), a.interval, a.from_ms, a.to_ms)
        print(json.dumps(result))
        return 0 if result["ok"] else 1
    elif a.cmd == "device":
        s = device_summary(load(a.file))
        print(json.dumps(s))
        return 0 if s["state"] == "Online" and s["failures"] == 0 else 1
    elif a.cmd == "devices-online":
        states = devices_online(load(a.file), a.ids)
        print(json.dumps(states))
        return 0 if all(v == "Online" for v in states.values()) else 1
    elif a.cmd == "modbus-read":
        print(modbus_read(a.host, a.port, a.unit, a.address, a.type, a.word_order))
    elif a.cmd == "compare":
        return 0 if close_enough(a.a, a.b, a.tolerance) else 1
    elif a.cmd == "mcp":
        return mcp_main(a)
    elif a.cmd == "claude-tools":
        with open(a.file) as f:
            calls = claude_tools(f)
        for name, ok, text in calls:
            print(json.dumps({"tool": name, "ok": ok, "text": text[:300]}, ensure_ascii=False))
        if a.tool:
            hits = [(ok, text) for name, ok, text in calls if tool_matches(name, a.tool)]
            if not hits:
                return 1
            if a.expect == "ok":
                return 0 if any(ok for ok, _ in hits) else 1
            if a.expect == "error":
                return 0 if all(not ok for ok, _ in hits) else 1
    elif a.cmd == "fingerprint":
        print(json.dumps(fingerprint(a.file)))
    elif a.cmd == "opcua-read":
        print(opcua_read(a.endpoint, a.node, os.environ.get("OPCUA_USERNAME"), os.environ.get("OPCUA_PASSWORD")))
    return 0


if __name__ == "__main__":
    sys.exit(main())
