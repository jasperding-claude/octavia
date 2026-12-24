#!/usr/bin/env python3
"""Evaluate the phase 1 gate soak test (docs/phase1-acceptance.md section 4).

Reads what `soak.sh` recorded in <out-dir>:
  monitor.jsonl   `octavia status` every few seconds, disk usage, systemd state
  marks.jsonl     disturbance time stamps
  history/*.json  exported history of the spot-check points
  events.json     events of the whole run

and prints a Markdown report with one section per GATE item. Items that need a
person (comparing PLC values with the PLC software, explaining events) are
listed for review rather than judged. Standard library only.

Usage:
  report.py <out-dir> --start <unix> --end <unix> --sim-start <unix>
            [--fault-device mb07] [--p99-ms 20] [--plc-device plc01]
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import statistics
import sys
from collections import Counter, defaultdict

GOOD_MASK = 0xC000  # top two quality bits; 0 = Good
# Seconds around a disturbance during which missing or Bad data is expected.
BEFORE, AFTER = 30, 120


def load_jsonl(path):
    if not os.path.exists(path):
        return []
    with open(path, encoding="utf-8") as f:
        return [json.loads(line) for line in f if line.strip()]


def duration_s(d):
    if isinstance(d, dict):
        return d.get("secs", 0) + d.get("nanos", 0) / 1e9
    return float(d or 0)


def windows(marks):
    """Return [(label, start, end)] from start/end pairs and point marks."""
    out, open_ = [], {}
    for m in sorted(marks, key=lambda m: m["t"]):
        if m["phase"] == "start":
            open_[m["label"]] = m["t"]
        elif m["phase"] == "end":
            out.append((m["label"], open_.pop(m["label"], m["t"]), m["t"]))
        else:
            out.append((m["label"], m["t"], m["t"]))
    out += [(label, t, t) for label, t in open_.items()]
    return sorted(out, key=lambda w: w[1])


def in_window(t, wins):
    for label, s, e in wins:
        if s - BEFORE <= t <= e + AFTER:
            return label
    return None


def in_fault(t, sim_start, every=60, length=5, slack=2):
    """modbus-sim fails [k*every, k*every+length) seconds after it started."""
    off = (t - sim_start) % every
    return off < length + slack or off > every - slack


class Report:
    def __init__(self, args):
        self.a = args
        d = args.out
        self.mon = [m for m in load_jsonl(os.path.join(d, "monitor.jsonl"))
                    if args.start <= m["t"] <= args.end]
        self.wins = [w for w in windows(load_jsonl(os.path.join(d, "marks.jsonl")))
                     if w[2] >= args.start and w[1] <= args.end]
        self.lines = []
        self.verdicts = {}

    def p(self, s=""):
        self.lines.append(s)

    def verdict(self, gate, ok, note=""):
        text = {True: "通过", False: "未通过", None: "需人工判断"}[ok]
        self.verdicts[gate] = (text, note)

    # GATE-01 -------------------------------------------------------------
    def crashes(self):
        self.p("## GATE-01 引擎无崩溃")
        pids = [(m["t"], m["mainPid"]) for m in self.mon if m.get("mainPid") not in ("", "0", None)]
        changes = [(t, prev, pid) for (t, pid), (_, prev) in zip(pids[1:], pids) if pid != prev]
        down = [m["t"] for m in self.mon if m["status"] is None]
        unplanned = []
        for t, prev, pid in changes:
            label = in_window(t, self.wins)
            planned = label is not None and "reboot" in label
            self.p(f"- {fmt(t)} 引擎进程 {prev} → {pid}（{label or '无对应扰动'}）")
            if not planned:
                unplanned.append(t)
        if not pids:
            self.p("- 没有 systemd 进程号记录，改看状态查询失败的时间点")
        gaps = [t for t in down if not in_window(t, self.wins)]
        self.p(f"- 状态查询失败 {len(down)} 次，其中不在任何扰动窗口内 {len(gaps)} 次")
        for t in gaps[:20]:
            self.p(f"  - {fmt(t)}")
        self.verdict("GATE-01", not unplanned and not gaps,
                     f"计划外重启 {len(unplanned)} 次，窗口外查询失败 {len(gaps)} 次")

    # GATE-02 -------------------------------------------------------------
    def completeness(self):
        self.p("## GATE-02 采集完整率")
        files = defaultdict(list)
        for f in glob.glob(os.path.join(self.a.out, "history", "*.json")):
            files[os.path.basename(f).rsplit(".", 2)[0]].append(f)
        if not files:
            self.p("- 没有导出的历史数据（先运行 `soak.sh collect`）")
            self.verdict("GATE-02", False, "缺历史数据")
            return
        total_exp = total_ok = total_unexplained = 0
        self.p("按扫描周期计数（周期从数据推算），跳过开始后第 1 分钟。")
        self.p("")
        self.p("| 点位 | 应有 | Good | 缺失 | Bad | 可解释 | 无法解释 |")
        self.p("| --- | --- | --- | --- | --- | --- | --- |")
        for point in sorted(files):
            rows = []
            for f in files[point]:
                with open(f, encoding="utf-8") as fh:
                    rows += [(row["ts"] / 1000, row["quality"]) for row in json.load(fh)]
            period = scan_period(rows)
            first = self.a.start + 60  # skip the first minute after start
            seen = {}
            for t, q in rows:
                k = int((t - first) // period)
                if k >= 0 and (k not in seen or (q & GOOD_MASK) == 0):
                    seen[k] = q
            expected = range((self.a.end - first) // period)
            good = missing = bad = explained = unexplained = 0
            fault_dev = point.startswith(self.a.fault_device + "_")
            for k in expected:
                s = first + k * period
                q = seen.get(k)
                ok = q is not None and (q & GOOD_MASK) == 0
                if ok:
                    good += 1
                    continue
                if q is None:
                    missing += 1
                else:
                    bad += 1
                if in_window(s, self.wins) or (fault_dev and in_fault(s, self.a.sim_start)):
                    explained += 1
                else:
                    unexplained += 1
            n = len(expected)
            total_exp += n
            total_ok += good + explained
            total_unexplained += unexplained
            self.p(f"| {point} | {n} | {good} | {missing} | {bad} | {explained} | {unexplained} |")
        ratio = total_ok / total_exp if total_exp else 0
        self.p(f"\n完整率（Good + 可解释）{ratio:.5%}；无法解释的缺失或 Bad 共 {total_unexplained} 秒")
        self.verdict("GATE-02", ratio >= 0.9999 and total_unexplained == 0,
                     f"{ratio:.5%}，无法解释 {total_unexplained} 秒")

    # GATE-03 -------------------------------------------------------------
    def latency(self):
        self.p("## GATE-03 延迟 p99")
        per_dev = defaultdict(list)
        for m in self.mon:
            if m["status"] is None or m["t"] < self.a.start + 60 or in_window(m["t"], self.wins):
                continue
            for dev, st in m["status"]["stats"]["devices"].items():
                per_dev[dev].append(duration_s(st["total"]["p99"]) * 1000)
        worst = 0.0
        self.p("| 设备 | 读周期 p99 中位数（毫秒） | 最大值（毫秒） |")
        self.p("| --- | --- | --- |")
        for dev in sorted(per_dev):
            v = per_dev[dev]
            worst = max(worst, max(v))
            self.p(f"| {dev} | {statistics.median(v):.1f} | {max(v):.1f} |")
        storage_lag = [
            st.get("last_sequence", 0) - st.get("cursor", 0)
            for m in self.mon if m["status"] and not in_window(m["t"], self.wins)
            for st in m["status"]["stats"]["storage"].values()
        ]
        lag = max(storage_lag, default=0)
        self.p(f"\n扰动窗口外存储积压最多 {lag} 批（应 ≤ 2，表示读到入库不排队）")
        if self.a.p99_ms is None:
            self.verdict("GATE-03", None, f"读周期 p99 最大 {worst:.1f} 毫秒；网关目标值未填")
        else:
            self.verdict("GATE-03", worst <= self.a.p99_ms and lag <= 2,
                         f"最大 {worst:.1f} 毫秒（目标 {self.a.p99_ms}），积压 {lag} 批")

    # GATE-04 -------------------------------------------------------------
    def memory(self):
        self.p("## GATE-04 引擎内存")
        series = [(m["t"], m["status"]["engine"]["rss"]) for m in self.mon if m["status"]]
        reboot = [s for label, s, _ in self.wins if "reboot" in label]
        stop = min(reboot) if reboot else self.a.end
        begin = self.a.start + 24 * 3600
        seg = [(t, r) for t, r in series if begin <= t < stop]
        if len(seg) < 10:
            self.p("- 第 24 小时到计划重启之间数据不足")
            self.verdict("GATE-04", False, "数据不足")
            return
        hour = lambda t0: [r for t, r in seg if t0 <= t < t0 + 3600]
        first = statistics.median(hour(seg[0][0]))
        mid_t = seg[0][0] + (seg[-1][0] - seg[0][0]) / 2
        mid = statistics.median(hour(mid_t - 1800))
        last = statistics.median(hour(seg[-1][0] - 3600))
        growth = (last - first) / 2**20
        a, b = (mid - first) / 2**20, (last - mid) / 2**20
        self.p(f"- 区间 {fmt(seg[0][0])} 至 {fmt(seg[-1][0])}（第 24 小时到计划重启前）")
        self.p(f"- 首小时中位数 {first / 2**20:.1f} MB，末小时 {last / 2**20:.1f} MB，增长 {growth:.2f} MB")
        self.p(f"- 前半段增长 {a:.2f} MB，后半段 {b:.2f} MB")
        self.p(f"- 全程最高 {max(r for _, r in series) / 2**20:.1f} MB")
        self.verdict("GATE-04", growth < 5 and b <= a, f"增长 {growth:.2f} MB，前 {a:.2f} / 后 {b:.2f}")

    # GATE-05 -------------------------------------------------------------
    def recovery(self):
        self.p("## GATE-05 扰动后恢复")

        def healthy(st):
            return is_healthy(st, self.a.fault_device)

        worst, rows = 0, []
        for label, _, end in self.wins:
            after = [m for m in self.mon if m["t"] >= end and m["status"]]
            back = next((m["t"] for m in after if healthy(m["status"])), None)
            secs = None if back is None else back - end
            rows.append((label, end, secs))
            worst = max(worst, 10**9 if secs is None else secs)
        self.p("| 扰动 | 结束时间 | 恢复用时（秒） |")
        self.p("| --- | --- | --- |")
        for label, end, secs in rows:
            self.p(f"| {label} | {fmt(end)} | {'未恢复' if secs is None else secs} |")
        self.p("\n存储补写不丢不重：看 GATE-02 表，扰动窗口内的缺失应只来自设备读失败，不来自存储")
        mqtt_ok = self.mqtt()
        self.verdict("GATE-05", bool(rows) and worst <= 120 and mqtt_ok is not False,
                     f"最慢 {worst if worst < 10**9 else '未恢复'} 秒；MQTT {mqtt_note(mqtt_ok)}")

    def mqtt(self):
        """Check the subscriber log for lost or repeated samples of one point."""
        if not self.a.mqtt_log:
            self.p("- MQTT 补发：未提供订阅记录（--mqtt-log），需人工判断")
            return None
        point = self.a.mqtt_point
        stamps = []
        with open(self.a.mqtt_log, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line.startswith("{"):
                    continue
                try:
                    msg = json.loads(line)
                except ValueError:
                    continue
                stamps += [p["ts"] for p in msg.get("points", []) if p.get("id") == point]
        stamps = [t for t in stamps if self.a.start * 1000 <= t <= self.a.end * 1000]
        if not stamps:
            self.p(f"- MQTT 补发：订阅记录里没有点位 {point}")
            return False
        dup = len(stamps) - len(set(stamps))
        uniq = sorted(set(stamps))
        gaps = [(a, b) for a, b in zip(uniq, uniq[1:]) if b - a > 1500]
        unexplained = [(a, b) for a, b in gaps if not in_window(a / 1000, self.wins)]
        out_of_order = sum(1 for a, b in zip(stamps, stamps[1:]) if b < a)
        self.p(f"- MQTT 补发（点位 {point}）：收到 {len(stamps)} 条，重复 {dup} 条，乱序 {out_of_order} 处，"
               f"间隔超过 1.5 秒 {len(gaps)} 处（扰动窗口外 {len(unexplained)} 处）")
        for a, b in unexplained[:20]:
            self.p(f"  - {fmt(a / 1000)} 到 {fmt(b / 1000)}")
        return dup == 0 and out_of_order == 0 and not unexplained

    # GATE-06 -------------------------------------------------------------
    def disk(self):
        self.p("## GATE-06 磁盘")
        by_day = defaultdict(list)
        for m in self.mon:
            if m.get("du") is not None:
                by_day[(m["t"] - self.a.start) // 86400].append(m["du"])
        self.p("| 第几天 | 数据目录最大（GB） |")
        self.p("| --- | --- |")
        for day in sorted(by_day):
            self.p(f"| {day + 1} | {max(by_day[day]) / 1e9:.1f} |")
        self.p("\n对照保留期：保留期过后每天删一张日表，数据目录应在保留期 + 1 天后不再增长")
        self.verdict("GATE-06", None, "按上表与保留期对照")

    # GATE-07 -------------------------------------------------------------
    def plc(self):
        self.p("## GATE-07 真实 PLC")
        files = glob.glob(os.path.join(self.a.out, "history", self.a.plc_device + "*.json"))
        files += glob.glob(os.path.join(self.a.out, "history", "plc_*.json"))
        if not files:
            self.p("- 没有 PLC 点位的历史数据")
            self.verdict("GATE-07", None, "无 PLC 数据")
            return
        bad_outside = 0
        for f in files:
            with open(f, encoding="utf-8") as fh:
                for row in json.load(fh):
                    t = int(row["ts"] // 1000)
                    if row["quality"] & GOOD_MASK and not in_window(t, self.wins):
                        bad_outside += 1
        self.p(f"- 扰动窗口外 PLC 点位 Bad 样本 {bad_outside} 个")
        self.p("- 数值抽查需对照 PLC 编程软件，填在记录表里")
        self.verdict("GATE-07", None if bad_outside == 0 else False, f"窗口外 Bad {bad_outside} 个；数值抽查人工判断")

    # GATE-08 -------------------------------------------------------------
    def events(self):
        self.p("## GATE-08 事件")
        path = os.path.join(self.a.out, "events.json")
        if not os.path.exists(path):
            self.p("- 没有 events.json")
            self.verdict("GATE-08", None, "缺事件导出")
            return
        with open(path, encoding="utf-8") as f:
            evs = [e for e in json.load(f) if self.a.start * 1000 <= e["ts"] <= self.a.end * 1000]
        kinds = Counter((e["kind"], e["severity"]) for e in evs)
        self.p("| 类型 | 级别 | 数量 |")
        self.p("| --- | --- | --- |")
        for (k, s), n in sorted(kinds.items()):
            self.p(f"| {k} | {s} | {n} |")
        self.p("")
        for label, s, e in self.wins:
            n = sum(1 for ev in evs if s - BEFORE <= ev["ts"] / 1000 <= e + AFTER)
            self.p(f"- {label}：窗口内事件 {n} 条")
        odd = [ev for ev in evs if ev["severity"] not in ("Info",)
               and not in_window(ev["ts"] / 1000, self.wins)
               and not (self.a.fault_device in json.dumps(ev.get("payload", ""))
                        or self.a.fault_device == ev.get("source"))]
        self.p(f"\n扰动窗口外、与故障设备无关的非 Info 事件 {len(odd)} 条（需逐条解释）：")
        for ev in odd[:50]:
            self.p(f"- {fmt(ev['ts'] / 1000)} {ev['kind']} {ev['severity']} {ev.get('source', '')} "
                   f"{json.dumps(ev.get('payload', ''), ensure_ascii=False)[:160]}")
        self.verdict("GATE-08", None if not odd else False, f"窗口外待解释 {len(odd)} 条")

    def run(self):
        for step in (self.crashes, self.completeness, self.latency, self.memory,
                     self.recovery, self.disk, self.plc, self.events):
            step()
            self.p()
        head = ["# 阶段 1 关口浸泡报告", "",
                f"时间 {fmt(self.a.start)} 至 {fmt(self.a.end)}，"
                f"状态记录 {len(self.mon)} 条，扰动 {len(self.wins)} 个", "",
                "| 项 | 结论 | 说明 |", "| --- | --- | --- |"]
        head += [f"| {g} | {v} | {n} |" for g, (v, n) in sorted(self.verdicts.items())]
        return "\n".join(head + [""] + self.lines)


def scan_period(rows):
    """Most common whole-second gap between consecutive samples (at least 1)."""
    ts = sorted(int(round(t)) for t, _ in rows)
    gaps = Counter(b - a for a, b in zip(ts, ts[1:]) if b > a)
    return max(1, gaps.most_common(1)[0][0]) if gaps else 1


def is_healthy(st, fault_device):
    """All devices but the faulty one online, storage caught up, sinks drained.

    One to three in-memory storage batches and a few queued MQTT messages are
    normal in steady state; a backlog shows as segments on disk, a sequence
    lag or a growing queue.
    """
    devs = st["stats"]["devices"]
    if any(d["state"] != "Online" for k, d in devs.items() if k != fault_device):
        return False
    for s in st["stats"]["storage"].values():
        lag = s.get("last_sequence", 0) - s.get("cursor", 0)
        if s.get("segments", 0) or s.get("spilled_bytes", 0) or lag > 5:
            return False
    for s in st["stats"]["sinks"].values():
        h = s.get("health", {})
        if h.get("connected") is False or h.get("queueEntries", 0) > 20:
            return False
    return True


def mqtt_note(ok):
    return {True: "不丢不重", False: "有丢失、重复或乱序", None: "未检查"}[ok]


def fmt(t):
    import datetime
    return datetime.datetime.fromtimestamp(t, datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%SZ")


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out")
    ap.add_argument("--start", type=int, required=True)
    ap.add_argument("--end", type=int, required=True)
    ap.add_argument("--sim-start", type=int, required=True, help="unix time from modbus-sim's 'started at' line")
    ap.add_argument("--fault-device", default="mb07")
    ap.add_argument("--plc-device", default="plc01")
    ap.add_argument("--p99-ms", type=float, help="gateway latency target (GATE-03)")
    ap.add_argument("--mqtt-log", help="mosquitto_sub output of one device topic (GATE-05)")
    ap.add_argument("--mqtt-point", default="sim00_s0", help="point to check in --mqtt-log")
    args = ap.parse_args(argv)
    if args.end <= args.start:
        ap.error("--end must be after --start")
    print(Report(args).run())
    return 0


if __name__ == "__main__":
    sys.exit(main())
