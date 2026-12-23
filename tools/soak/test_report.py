"""Unit tests for report.py: python3 -m unittest discover -s tools/soak"""

import contextlib
import io
import json
import os
import tempfile
import unittest

import report

START = 1_800_000_000
DAY = 86400


def status(states=None, rss=60 << 20, p99_ms=10.0, lag=0, segments=0, queue=0, connected=True):
    states = states or {"mb00": "Online", "mb07": "Online"}
    return {
        "engine": {"rss": rss, "cpu": 1.0, "diskFree": 1 << 40},
        "stats": {
            "devices": {
                k: {"state": v, "total": {"p99": {"secs": 0, "nanos": int(p99_ms * 1e6)}}}
                for k, v in states.items()
            },
            "storage": {"sqlite": {"cursor": 100, "last_sequence": 100 + lag, "segments": segments,
                                   "spilled_bytes": segments * 1000, "memory_batches": 1}},
            "sinks": {"mqtt": {"health": {"connected": connected, "queueEntries": queue}}},
        },
    }


class Fixture:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name
        os.makedirs(os.path.join(self.dir, "history"))

    def monitor(self, rows):
        with open(os.path.join(self.dir, "monitor.jsonl"), "w") as f:
            for r in rows:
                f.write(json.dumps(r) + "\n")

    def marks(self, rows):
        with open(os.path.join(self.dir, "marks.jsonl"), "w") as f:
            for r in rows:
                f.write(json.dumps(r) + "\n")

    def history(self, point, samples):
        path = os.path.join(self.dir, "history", f"{point}.{START}.json")
        with open(path, "w") as f:
            json.dump([{"point": point, "ts": t * 1000, "quality": q, "value": 1.0} for t, q in samples], f)

    def run(self, *extra, end=START + 600):
        args = [self.dir, "--start", str(START), "--end", str(end), "--sim-start", str(START), *extra]
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            report.main(args)
        return out.getvalue()


def verdict(text, gate):
    for line in text.splitlines():
        if line.startswith(f"| {gate} |"):
            return line.split("|")[2].strip()
    raise AssertionError(f"{gate} missing")


class WindowTests(unittest.TestCase):
    def test_windows_pairs_and_points(self):
        w = report.windows([
            {"t": 10, "label": "a", "phase": "start"},
            {"t": 20, "label": "a", "phase": "end"},
            {"t": 30, "label": "b", "phase": "point"},
        ])
        self.assertEqual(w, [("a", 10, 20), ("b", 30, 30)])
        self.assertEqual(report.in_window(20 + report.AFTER, w), "a")
        self.assertIsNone(report.in_window(5 - report.BEFORE - 1, w))

    def test_fault_window(self):
        self.assertTrue(report.in_fault(START + 3, START))
        self.assertTrue(report.in_fault(START + 60 + 6, START))  # slack
        self.assertFalse(report.in_fault(START + 30, START))

    def test_scan_period(self):
        self.assertEqual(report.scan_period([(t, 0) for t in range(0, 50, 5)]), 5)
        self.assertEqual(report.scan_period([]), 1)

    def test_healthy(self):
        self.assertTrue(report.is_healthy(status(lag=2, queue=5), "mb07"))
        self.assertTrue(report.is_healthy(status({"mb00": "Online", "mb07": "Backoff"}), "mb07"))
        self.assertFalse(report.is_healthy(status({"mb00": "Reconnecting"}), "mb07"))
        self.assertFalse(report.is_healthy(status(segments=1), "mb07"))
        self.assertFalse(report.is_healthy(status(connected=False), "mb07"))
        self.assertFalse(report.is_healthy(status(queue=500), "mb07"))


class ReportTests(unittest.TestCase):
    def fixture(self):
        fx = Fixture()
        self.addCleanup(fx.tmp.cleanup)
        return fx

    def test_clean_run_passes(self):
        fx = self.fixture()
        fx.monitor([{"t": START + i * 10, "du": 1, "free": 1, "mainPid": "42", "nRestarts": "0",
                     "status": status()} for i in range(61)])
        fx.marks([{"t": START + 300, "label": "kill-modbus", "phase": "point"}])
        fx.history("mb00_r0", [(t, 0) for t in range(START, START + 600)])
        # mb07 fails 5 s per minute: Bad there is explained.
        fx.history("mb07_r0", [(t, 0x8001 if report.in_fault(t, START, slack=0) else 0)
                               for t in range(START, START + 600)])
        text = fx.run("--p99-ms", "20")
        self.assertEqual(verdict(text, "GATE-01"), "通过")
        self.assertEqual(verdict(text, "GATE-02"), "通过")
        self.assertEqual(verdict(text, "GATE-03"), "通过")
        self.assertEqual(verdict(text, "GATE-05"), "通过")

    def test_unexplained_gap_and_restart_fail(self):
        fx = self.fixture()
        rows = [{"t": START + i * 10, "du": 1, "free": 1, "mainPid": "42" if i < 30 else "43",
                 "nRestarts": "0", "status": status(p99_ms=50)} for i in range(61)]
        fx.monitor(rows)
        fx.marks([])
        fx.history("mb00_r0", [(t, 0) for t in range(START, START + 600) if not 200 <= t - START < 210])
        text = fx.run("--p99-ms", "20")
        self.assertEqual(verdict(text, "GATE-01"), "未通过")
        self.assertEqual(verdict(text, "GATE-02"), "未通过")
        self.assertIn("无法解释 10 秒", text)
        self.assertEqual(verdict(text, "GATE-03"), "未通过")

    def test_memory_growth(self):
        fx = self.fixture()
        end = START + 60 * 3600
        grow = lambda t: (60 << 20) + int((t - START) / 3600 * (1 << 20))  # 1 MB per hour
        fx.monitor([{"t": t, "du": 1, "free": 1, "mainPid": "1", "nRestarts": "0",
                     "status": status(rss=grow(t))} for t in range(START, end, 600)])
        fx.marks([])
        text = fx.run(end=end)
        self.assertEqual(verdict(text, "GATE-04"), "未通过")
        self.assertIn("增长 3", text)  # about 35 MB over 24..60 h

    def test_mqtt_log(self):
        fx = self.fixture()
        fx.monitor([{"t": START + i * 10, "du": 1, "free": 1, "mainPid": "1", "nRestarts": "0",
                     "status": status()} for i in range(61)])
        fx.marks([])
        log = os.path.join(fx.dir, "mqtt.log")
        with open(log, "w") as f:
            for t in [*range(START, START + 100), START + 99]:  # one duplicate
                f.write(json.dumps({"points": [{"id": "sim00_s0", "ts": t * 1000}]}) + "\n")
        text = fx.run("--mqtt-log", log)
        self.assertIn("重复 1 条", text)
        self.assertEqual(verdict(text, "GATE-05"), "未通过")


if __name__ == "__main__":
    unittest.main()
