"""Unit tests for tools/field/fieldtool.py (python3 -m unittest discover -s tools/field)."""
import json
import os
import socket
import struct
import tempfile
import threading
import unittest

import fieldtool


class Points(unittest.TestCase):
    def test_parse_points_keeps_colons_in_address(self):
        self.assertEqual(
            fieldtool.parse_points("a:40001:int16 ua:ns=2;s=Temp:float"),
            [("a", "40001", "int16"), ("ua", "ns=2;s=Temp", "float")],
        )

    def test_parse_points_rejects_missing_type(self):
        with self.assertRaises(ValueError):
            fieldtool.parse_points("onlyid")


class Channels(unittest.TestCase):
    def test_rtu_channel_from_env(self):
        env = {"RTU_PORT": "/dev/ttyUSB0", "RTU_BAUD": "19200", "RTU_PARITY": "even", "RTU_POINTS": "v:30001:float32"}
        ch = fieldtool.channel("rtu", env)
        dev = ch["devices"][0]
        self.assertEqual(ch["driver"], "octavia.driver.modbus")
        self.assertEqual(dev["params"]["baud"], 19200)
        self.assertEqual(dev["params"]["parity"], "even")
        self.assertEqual(dev["points"][0]["address"], "30001")
        self.assertEqual(dev["scanGroups"], {"fast": "1s"})

    def test_opcua_auth_only_when_username_set(self):
        env = {"OPCUA_ENDPOINT": "opc.tcp://x:4840", "OPCUA_POINTS": "t:ns=2;s=T:float"}
        self.assertNotIn("auth", fieldtool.channel("opcua", env)["devices"][0]["params"])
        env["OPCUA_USERNAME"] = "u"
        self.assertEqual(fieldtool.channel("opcua", env)["devices"][0]["params"]["auth"]["username"], "u")

    def test_merge_adds_and_replaces_channels_keeping_the_rest(self):
        current = {"version": 3, "doc": {"node": {"id": "gw"}, "channels": [{"id": "machine"}, {"id": "field-plc", "old": 1}]}}
        doc = fieldtool.merge(current, [{"id": "field-plc"}, {"id": "field-rtu"}])
        self.assertEqual([c["id"] for c in doc["channels"]], ["machine", "field-plc", "field-rtu"])
        self.assertNotIn("old", doc["channels"][1])
        self.assertEqual(doc["node"], {"id": "gw"})
        self.assertEqual(len(current["doc"]["channels"]), 2)  # input untouched


class History(unittest.TestCase):
    def rows(self, ts, quality=0):
        return [{"ts": t, "quality": quality, "value": 1.0} for t in ts]

    def test_one_sample_per_second_passes(self):
        r = fieldtool.check_history(self.rows(range(0, 60_000, 1000)), 1, 0, 60_000)
        self.assertTrue(r["ok"], r)

    def test_gap_fails(self):
        ts = list(range(0, 30_000, 1000)) + list(range(33_000, 60_000, 1000))
        r = fieldtool.check_history(self.rows(ts), 1, 0, 60_000)
        self.assertFalse(r["ok"])
        self.assertEqual(r["max_gap_ms"], 4000)

    def test_bad_quality_fails(self):
        rows = self.rows(range(0, 10_000, 1000))
        rows[3]["quality"] = 0x8000
        self.assertFalse(fieldtool.check_history(rows, 1, 0, 10_000)["ok"])

    def test_subscription_mode_checks_quality_only(self):
        self.assertTrue(fieldtool.check_history(self.rows([0, 50_000]), 0, 0, 60_000)["ok"])
        self.assertFalse(fieldtool.check_history([], 0, 0, 60_000)["ok"])


class Devices(unittest.TestCase):
    def test_device_summary(self):
        dev = {"stats": {"state": "Online", "total": {"failures": 0, "reads": 9, "last_error": None}}}
        self.assertEqual(fieldtool.device_summary(dev)["failures"], 0)

    def test_devices_online(self):
        status = {"stats": {"devices": {"a": {"state": "Online"}, "b": {"state": "Offline"}}}}
        self.assertEqual(fieldtool.devices_online(status, ["a", "b", "c"]), {"a": "Online", "b": "Offline", "c": None})

    def test_close_enough(self):
        self.assertTrue(fieldtool.close_enough("12.3456", "12.3457", 1e-4))
        self.assertFalse(fieldtool.close_enough("12.3", "12.4", 1e-4))
        self.assertTrue(fieldtool.close_enough("0", "0", 1e-4))


class FakeModbus(threading.Thread):
    """Answers one read request with fixed register values."""

    def __init__(self, registers):
        super().__init__(daemon=True)
        self.registers = registers
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(1)
        self.port = self.sock.getsockname()[1]
        self.request = None

    def run(self):
        conn, _ = self.sock.accept()
        with conn:
            head = conn.recv(7)
            tid, _, length, unit = struct.unpack(">HHHB", head)
            function, offset, count = struct.unpack(">BHH", conn.recv(length - 1))
            self.request = (unit, function, offset, count)
            words = self.registers[offset : offset + count]
            body = struct.pack(">BB", function, 2 * count) + b"".join(struct.pack(">H", w) for w in words)
            conn.sendall(struct.pack(">HHHB", tid, 0, len(body) + 1, unit) + body)


class Modbus(unittest.TestCase):
    def test_parse_address(self):
        self.assertEqual(fieldtool.parse_address("40001"), (3, 0))
        self.assertEqual(fieldtool.parse_address("30003"), (4, 2))
        self.assertEqual(fieldtool.parse_address("400010"), (3, 9))
        with self.assertRaises(ValueError):
            fieldtool.parse_address("00001")

    def test_decode_word_order(self):
        hi, lo = struct.unpack(">HH", struct.pack(">f", 1.5))
        self.assertEqual(fieldtool.decode([hi, lo], "float32"), 1.5)
        self.assertEqual(fieldtool.decode([lo, hi], "float32", "little"), 1.5)
        self.assertEqual(fieldtool.decode([0xFFFF], "int16"), -1)
        self.assertEqual(fieldtool.decode([0xFFFF], "uint16"), 65535)

    def test_read_float_from_holding_registers(self):
        hi, lo = struct.unpack(">HH", struct.pack(">f", 21.25))
        server = FakeModbus([7, hi, lo])
        server.start()
        value = fieldtool.modbus_read("127.0.0.1", server.port, 5, "40002", "float32")
        server.join(5)
        self.assertEqual(value, 21.25)
        self.assertEqual(server.request, (5, 3, 1, 2))

    def test_read_input_register(self):
        server = FakeModbus([0, 0xFFFE])
        server.start()
        self.assertEqual(fieldtool.modbus_read("127.0.0.1", server.port, 1, "30002", "int16"), -2)
        server.join(5)
        self.assertEqual(server.request[1], 4)


class Claude(unittest.TestCase):
    STREAM = [
        json.dumps({"type": "system", "subtype": "init", "tools": ["mcp__octavia__node_health"]}),
        json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t1", "name": "mcp__octavia__node_health"}]}}),
        json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "ok"}]}]}}),
        json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "t2", "name": "mcp__octavia__config_apply"}]}}),
        json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "t2", "is_error": True, "content": "insufficient role"}]}}),
    ]

    def test_tool_calls_and_results(self):
        calls = fieldtool.claude_tools(self.STREAM)
        self.assertEqual(calls, [("mcp__octavia__node_health", True, "ok"), ("mcp__octavia__config_apply", False, "insufficient role")])

    def test_tool_name_matching(self):
        self.assertTrue(fieldtool.tool_matches("mcp__octavia__node_health", "node.health"))
        self.assertTrue(fieldtool.tool_matches("mcp__octavia__node.health", "node.health"))
        self.assertFalse(fieldtool.tool_matches("mcp__octavia__node_info", "node.health"))

    def test_cli_expect(self):
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as f:
            f.write("\n".join(self.STREAM))
        try:
            self.assertEqual(fieldtool.main(["claude-tools", f.name, "--tool", "node.health", "--expect", "ok"]), 0)
            self.assertEqual(fieldtool.main(["claude-tools", f.name, "--tool", "config.apply", "--expect", "error"]), 0)
            self.assertEqual(fieldtool.main(["claude-tools", f.name, "--tool", "history.query", "--expect", "ok"]), 1)
        finally:
            os.unlink(f.name)


class Certificates(unittest.TestCase):
    def test_pem_and_der_have_the_same_fingerprint(self):
        der = b"\x30\x03\x02\x01\x01"
        pem = b"-----BEGIN CERTIFICATE-----\nMAMCAQE=\n-----END CERTIFICATE-----\n"
        with tempfile.TemporaryDirectory() as d:
            open(os.path.join(d, "a.der"), "wb").write(der)
            open(os.path.join(d, "a.pem"), "wb").write(pem)
            self.assertEqual(fieldtool.fingerprint(os.path.join(d, "a.der")), fieldtool.fingerprint(os.path.join(d, "a.pem")))


if __name__ == "__main__":
    unittest.main()
