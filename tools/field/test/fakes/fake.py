#!/usr/bin/env python3
"""Fake system commands for tools/field/selftest.sh.

Every fake command (systemctl, octavia, journalctl, reboot, sleep, nft, ssh, scp,
sudo, claude, systemd-run, id, usermod, cargo, ss, mosquitto, mosquitto_sub) is a
symlink to this file; the command name selects the behaviour. Shared state lives
in $FAKE_STATE/state.json. Nothing here touches the real system: the "engine" is
a `sleep` process so that `kill -9 <MainPID>` has something real to kill.
"""
import fcntl
import json
import os
import re
import signal
import subprocess
import sys
import time

STATE_DIR = os.environ["FAKE_STATE"]
STATE = os.path.join(STATE_DIR, "state.json")
SYSTEMD = os.environ.get("FIELD_SYSTEMD_DIR", "/nonexistent")
NAME = os.path.basename(sys.argv[0])
ARGS = sys.argv[1:]


_LOCK = None


def load():
    """Read the shared state under an exclusive lock; save() or release() unlocks.

    Several fakes run at the same time (the soak monitor polls `octavia status`
    while the driver runs disturbances), so every read-modify-write holds the lock.
    """
    global _LOCK
    if _LOCK is None:
        _LOCK = open(STATE + ".lock", "w")
        fcntl.flock(_LOCK, fcntl.LOCK_EX)
    try:
        with open(STATE) as f:
            return json.load(f)
    except FileNotFoundError:
        return {"units": {}, "configs": [], "tokens": {}, "journal": [], "groups": {}, "nft": [], "calls": []}


def release():
    global _LOCK
    if _LOCK is not None:
        fcntl.flock(_LOCK, fcntl.LOCK_UN)
        _LOCK.close()
        _LOCK = None


def save(s):
    tmp = f"{STATE}.{os.getpid()}.tmp"
    with open(tmp, "w") as f:
        json.dump(s, f)
    os.replace(tmp, STATE)
    release()


def log_call(s):
    s["calls"].append([NAME] + ARGS)


def alive(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    # a zombie child of a finished fake is not alive either
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().split()[2] != "Z"
    except OSError:
        return False


def spawn():
    p = subprocess.Popen(["sleep", "100000"], start_new_session=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    with open(os.path.join(STATE_DIR, "pids"), "a") as f:
        f.write(f"{p.pid}\n")
    return p.pid


def stall_after():
    path = os.path.join(SYSTEMD, "octavia.service.d", "zz-field-stall.conf")
    if not os.path.exists(path):
        return None
    m = re.search(r"--test-stall-after (\d+)", open(path).read())
    return int(m.group(1)) if m else None


def engine_tick(s):
    """Emulate systemd for the octavia unit: restart after kill -9, watchdog after a stall."""
    u = s["units"].get("octavia")
    if not u or u.get("active") != "active":
        return
    now = time.time()
    stall = stall_after()
    if stall is not None and u.get("stall_started", 0) and now > u["start"] + stall + 3:
        try:
            os.kill(u["pid"], signal.SIGKILL)
        except OSError:
            pass
        s["journal"].append("octavia.service: Watchdog timeout (limit 20s)!")
        u["start"] = u["start"] + stall + 3
        u["pid"] = spawn()
        u["restarts"] += 1
    elif not alive(u["pid"]):
        u["pid"] = spawn()
        u["restarts"] += 1
        u["start"] = now


def unit(s, name):
    return s["units"].setdefault(name, {"active": "inactive", "enabled": "disabled", "pid": 0, "restarts": 0, "start": 0})


def start_unit(s, name):
    u = unit(s, name)
    if name == "octavia":
        if u.get("pid") and alive(u["pid"]):
            os.kill(u["pid"], signal.SIGKILL)
        u["pid"] = spawn()
        u["start"] = time.time()
        u["stall_started"] = 1 if stall_after() is not None else 0
    u["active"] = "active"


def systemctl():
    s = load()
    log_call(s)
    engine_tick(s)
    args = [a for a in ARGS if a not in ("--quiet", "--no-pager", "--now", "--value")]
    cmd = args[0] if args else ""
    rc = 0
    if cmd == "is-active":
        states = [unit(s, n.replace(".service", ""))["active"] for n in args[1:]]
        if "--quiet" not in ARGS:
            print("\n".join(states))
        rc = 0 if all(x == "active" for x in states) else 3
    elif cmd == "is-enabled":
        st = unit(s, args[1].replace(".service", ""))["enabled"]
        print(st)
        rc = 0 if st == "enabled" else 1
    elif cmd == "show":
        u = unit(s, args[1])
        prop = args[args.index("-p") + 1]
        value = {
            "MainPID": u["pid"] if u["active"] == "active" else 0,
            "NRestarts": u["restarts"],
            "ExecMainStartTimestamp": time.strftime("%a %Y-%m-%d %H:%M:%S UTC", time.gmtime(u["start"])),
            "WatchdogUSec": "15s",
            "TimeoutAbortUSec": "5s",
            "User": "octavia",
        }.get(prop, "")
        print(value)
    elif cmd in ("restart", "start"):
        for n in args[1:]:
            start_unit(s, n.replace(".service", ""))
    elif cmd == "stop":
        for n in args[1:]:
            unit(s, n.replace(".service", ""))["active"] = "inactive"
    elif cmd == "enable":
        for n in args[1:]:
            unit(s, n.replace(".service", ""))["enabled"] = "enabled"
            if "--now" in ARGS:
                start_unit(s, n.replace(".service", ""))
    elif cmd == "disable":
        for n in args[1:]:
            u = unit(s, n.replace(".service", ""))
            u["enabled"] = "disabled"
            if "--now" in ARGS:
                u["active"] = "inactive"
    save(s)
    return rc


def journalctl():
    s = load()
    engine_tick(s)
    save(s)
    if "octavia-soak-sim" in ARGS:
        print(f"modbus-sim started at unix {s.get('sim_start', 1798500000)}")
        return 0
    print("\n".join(s["journal"]))
    return 0


# ---------- octavia CLI ----------

DEFAULT = {"channels": [{"id": "machine", "driver": "octavia.driver.host", "devices": [{"id": "host", "points": [{"id": "cpu_usage"}]}]}]}


def devices_of(doc):
    if isinstance(doc, dict):
        return [d["id"] for c in doc.get("channels", []) for d in c.get("devices", [])]
    return re.findall(r"\bid: (mb\d\d|sim\d\d|sim-extra|plc01|host)\b", doc)


def octavia():
    s = load()
    log_call(s)
    engine_tick(s)
    args = list(ARGS)
    for opt in ("--data-dir", "--url", "--token"):
        if opt in args:
            i = args.index(opt)
            del args[i : i + 2]
    args = [a for a in args if a != "--json"]
    out = None
    rc = 0
    if args[:1] == ["--version"]:
        out = "octavia 0.1.0 (fake)"
    elif args[:2] == ["service", "install"]:
        u = unit(s, "octavia")
        u["enabled"] = "enabled"
        start_unit(s, "octavia")
        if not s["configs"]:
            s["configs"] = [DEFAULT]
    elif args[:2] == ["service", "uninstall"]:
        u = unit(s, "octavia")
        u.update(active="inactive", enabled="disabled")
        if "--purge" in args:
            s["configs"], s["tokens"] = [], {}
    elif unit(s, "octavia")["active"] != "active":
        print("error: connection refused", file=sys.stderr)
        save(s)
        return 1
    elif args[0] == "status":
        offline = os.environ.get("FAKE_OFFLINE", "").split()
        devs = {d: {"state": "Offline" if d in offline else "Online", "total": {"failures": 0}} for d in devices_of(s["configs"][-1])}
        out = {"engine": {"rss": 60_000_000}, "stats": {"devices": devs, "sinks": {}, "storage": {"sqlite": {"cursor": 1, "last_sequence": 1}}}}
    elif args[:2] == ["config", "get"]:
        doc = s["configs"][-1]
        out = {"doc": doc if isinstance(doc, dict) else {"raw": True}, "version": len(s["configs"])}
    elif args[:2] == ["config", "history"]:
        out = [{"version": i + 1, "author": "fake"} for i in range(len(s["configs"]))]
    elif args[:2] == ["config", "validate"]:
        out = "valid"
    elif args[:2] == ["config", "apply"]:
        text = open(args[args.index("-f") + 1]).read()
        try:
            s["configs"].append(json.loads(text))
        except ValueError:
            s["configs"].append(text)
        out = {"version": len(s["configs"])}
    elif args[:2] == ["config", "rollback"]:
        s["configs"].append(s["configs"][int(args[2]) - 1])
        out = {"version": len(s["configs"])}
    elif args[:2] == ["device", "get"]:
        state = "Offline" if args[2] in os.environ.get("FAKE_OFFLINE", "").split() else "Online"
        failures = int(os.environ.get("FAKE_FAILURES", "0"))
        out = {"id": args[2], "points": [], "stats": {"state": state, "total": {"failures": failures, "reads": 10, "last_error": None}}}
    elif args[:2] == ["point", "read"]:
        values = dict(kv.split("=") for kv in os.environ.get("FAKE_VALUES", "").split())
        out = {p: {"value": float(values.get(p, 1.0)), "quality": 0, "ts": int(time.time() * 1000)} for p in args[2:]}
    elif args[0] == "history":
        frm = parse_time(args[args.index("--from") + 1])
        to = parse_time(args[args.index("--to") + 1])
        out = [{"point": args[1], "ts": t, "quality": 0, "value": 1.0} for t in range(frm, to, 1000)]
    elif args[0] == "events":
        out = []
    elif args[:2] == ["token", "create"]:
        tok = f"oct_fake_{args[2]}"
        s["tokens"][args[2]] = {"token": tok, "role": args[args.index("--role") + 1], "revoked": False}
        out = {"token": tok}
    elif args[:2] == ["token", "revoke"]:
        s["tokens"].setdefault(args[2], {})["revoked"] = True
        out = {"ok": True}
    elif args[:2] == ["token", "list"]:
        out = [{"name": n, "role": t.get("role"), "revoked": t.get("revoked")} for n, t in s["tokens"].items()]
    elif args[:2] == ["processor", "reload"]:
        out = {"ok": True}
    else:
        print(f"fake octavia: unsupported {args}", file=sys.stderr)
        rc = 2
    save(s)
    if out is not None:
        print(out if isinstance(out, str) else json.dumps(out))
    return rc


def parse_time(v):
    if v == "now":
        return int(time.time() * 1000)
    if v.startswith("-"):
        return int((time.time() - int(re.sub(r"\D", "", v))) * 1000)
    return int(time.mktime(time.strptime(v, "%Y-%m-%dT%H:%M:%SZ")) - time.timezone) * 1000


# ---------- other fakes ----------


def sleep():
    # Time runs 100 times faster, but never below 10 ms, so loops still make progress.
    secs = sum(float(re.sub(r"[smh]$", "", a)) * {"s": 1, "m": 60, "h": 3600}.get(a[-1], 1) for a in ARGS)
    time.sleep(max(0.01, secs / 100))
    return 0


def reboot():
    s = load()
    log_call(s)
    s["rebooted"] = s.get("rebooted", 0) + 1
    save(s)
    if os.environ.get("FAKE_REBOOT_KILLS_PARENT"):
        os.kill(os.getppid(), signal.SIGTERM)
    return 0


def nft():
    s = load()
    log_call(s)
    rc = 0
    text = " ".join(ARGS)
    if text.startswith("list table inet octavia_field"):
        rc = 0 if s.get("nft_table") else 1
    elif text.startswith("add table inet octavia_field"):
        s["nft_table"] = True
    elif text.startswith("add rule inet octavia_field"):
        s["nft"].append(text)
    elif text.startswith("delete table inet octavia_field"):
        s["nft_table"] = False
        s["nft"] = []
    save(s)
    return rc


def ssh():
    s = load()
    log_call(s)
    save(s)
    args = list(ARGS)
    if "-N" in args:
        # Tunnel: serve a fake MCP endpoint on the forwarded local port.
        spec = args[args.index("-L") + 1]
        port = spec.split(":")[0]
        os.execvp(sys.executable, [sys.executable, os.path.join(os.path.dirname(os.path.realpath(__file__)), "mcp_server.py"), port])
    while args and args[0].startswith("-"):
        args = args[2:] if args[0] in ("-o", "-p", "-i") else args[1:]
    command = " ".join(args[1:])
    return subprocess.call(["bash", "-c", command])


def scp():
    s = load()
    log_call(s)
    save(s)
    src, dst = ARGS[-2], ARGS[-1]
    src = src.split(":", 1)[1] if ":" in src else src
    return subprocess.call(["cp", src, dst])


def sudo():
    # Drop sudo's own options (-u USER takes a value) and VAR=value assignments.
    args = list(ARGS)
    while args and ("=" in args[0] or args[0].startswith("-")):
        args = args[2:] if args[0] in ("-u", "-g") else args[1:]
    return subprocess.call(args)


def claude():
    s = load()
    log_call(s)
    save(s)
    if ARGS[:2] == ["mcp", "add"] or ARGS[:2] == ["mcp", "remove"]:
        return 0
    prompt = ARGS[ARGS.index("-p") + 1]
    events = [{"type": "system", "subtype": "init", "mcp_servers": [{"name": "octavia", "status": "connected"}], "tools": [f"mcp__octavia__t{i}" for i in range(25)]}]
    calls = []
    if "node.health" in prompt:
        calls = [("mcp__octavia__node_health", False, "{\"engine\":{}}")]
    elif "history.query" in prompt:
        calls = [("mcp__octavia__history_query", False, "[{\"value\":1}]")]
    elif "config.apply" in prompt:
        calls = [("mcp__octavia__config_apply", True, "insufficient role: requires Engineer")]
    for i, (name, err, text) in enumerate(calls):
        events.append({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": f"t{i}", "name": name}]}})
        events.append({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": f"t{i}", "is_error": err, "content": text}]}})
    events.append({"type": "result", "result": "done"})
    print("\n".join(json.dumps(e) for e in events))
    return 0


def systemd_run():
    s = load()
    log_call(s)
    name = ARGS[ARGS.index("--unit") + 1]
    unit(s, name)["active"] = "active"
    for a in ARGS:
        if a.startswith("StandardOutput=append:"):
            open(a.split(":", 1)[1], "a").close()
    save(s)
    return 0


def id_():
    if ARGS[:1] == ["-nG"] and len(ARGS) == 2:
        s = load()
        release()
        print(" ".join(s["groups"].get(ARGS[1], [ARGS[1]])))
        return 0
    os.execvp("/usr/bin/id", ["id"] + ARGS)


def usermod():
    s = load()
    log_call(s)
    s["groups"].setdefault(ARGS[-1], [ARGS[-1]]).append(ARGS[ARGS.index("-aG") + 1])
    save(s)
    return 0


def cargo():
    s = load()
    log_call(s)
    save(s)
    if "package" in ARGS:
        target = ARGS[ARGS.index("--target") + 1]
        os.makedirs("target/package", exist_ok=True)
        with open(f"target/package/octavia-0.1.0-{target}.tar.gz", "w") as f:
            f.write("fake package")
    if "soak-config" in ARGS:
        out = ARGS[ARGS.index("--out") + 1]
        ids = [f"mb0{i}" for i in range(8)] + ["sim00", "sim01", "host"]
        if "--plc-host" in ARGS:
            ids.append("plc01")
        if "--extra-device" in ARGS:
            ids.append("sim-extra")
        with open(out, "w") as f:
            f.write("channels:\n" + "".join(f"  - id: {i}\n" for i in ids))
    return 0


def mise():
    # `mise exec -- <cmd>` runs the command; everything else (install, trust) is a no-op.
    if "--" in ARGS:
        cmd = ARGS[ARGS.index("--") + 1 :]
        os.execvp(cmd[0], cmd)
    s = load()
    log_call(s)
    save(s)
    return 0


def ss():
    for port in list(range(15020, 15028)) + [1883]:
        print(f"LISTEN 0 128 0.0.0.0:{port} 0.0.0.0:*")
    return 0


def nothing():
    s = load()
    log_call(s)
    save(s)
    return 0


HANDLERS = {
    "systemctl": systemctl,
    "journalctl": journalctl,
    "octavia": octavia,
    "sleep": sleep,
    "reboot": reboot,
    "nft": nft,
    "ssh": ssh,
    "scp": scp,
    "sudo": sudo,
    "claude": claude,
    "systemd-run": systemd_run,
    "id": id_,
    "usermod": usermod,
    "cargo": cargo,
    "ss": ss,
    "mise": mise,
    "mosquitto": nothing,
    "mosquitto_sub": nothing,
    "wall": nothing,
}

if __name__ == "__main__":
    sys.exit(HANDLERS[NAME]())
