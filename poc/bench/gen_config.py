"""Generate the PoC load-test configuration: 8 Modbus devices (Rust sidecar) and
2 prototype-simulator devices (C# driver host), 1000 float points each = 10,000 points."""
import json, sys

modbus_devices = int(sys.argv[1]) if len(sys.argv) > 1 else 8
dotnet_devices = int(sys.argv[2]) if len(sys.argv) > 2 else 2
points = int(sys.argv[3]) if len(sys.argv) > 3 else 1000

cfg = {
    "scan_ms": 1000,
    "sqlite": "bench/data/octavia.db",
    "retention_s": 600,
    "processor": {"wasm": "processors/build/scale_deadband_v1.wasm", "scale": 1.0, "offset": 0.0, "deadband": 0.05},
    "mcp_listen": "127.0.0.1:8730",
    "stats_file": "bench/data/stats.jsonl",
    "stats_every_s": 10,
    "sidecars": [
        {"id": "modbus", "program": "target/release/modbus-sidecar",
         "args": ["--listen", "127.0.0.1:50061"], "endpoint": "http://127.0.0.1:50061"},
        {"id": "dotnet-host", "program": "/root/.dotnet/dotnet",
         "args": ["dotnet/out/Octavia.DriverHost.dll", "--listen", "127.0.0.1:50062"], "endpoint": "http://127.0.0.1:50062"},
    ],
    "devices": [],
}
for i in range(modbus_devices):
    cfg["devices"].append({
        "id": f"press-{i+1:02d}", "sidecar": "modbus",
        "params": {"host": "127.0.0.1", "port": 15020 + i, "unit": 1, "timeout_ms": 800},
        "points": {"count": points, "start": 40001, "step": 2, "data_type": "float32", "prefix": "temp"},
    })
for i in range(dotnet_devices):
    cfg["devices"].append({
        "id": f"sim-{i+1:02d}", "sidecar": "dotnet-host",
        "params": {"driver": "Simulator", "name": f"sim-{i+1:02d}"},
        "points": {"count": points, "start": 1, "step": 1, "data_type": "float", "prefix": "press" if i % 2 == 0 else "flow"},
    })
json.dump(cfg, sys.stdout, indent=2)
