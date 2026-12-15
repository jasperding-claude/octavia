#!/usr/bin/env bash
# PoC soak test: 10,000 points at 1 s for DURATION_MIN minutes.
# Device press-08 faults (Modbus exception) 5 s of every 60 s; at the halfway point
# the Modbus sidecar is killed once to measure self-healing under load.
set -u
cd "$(dirname "$0")/.."
DURATION_MIN=${DURATION_MIN:-60}
pkill -f octavia-engine; pkill -f modbus-sidecar; pkill -f Octavia.DriverHost; pkill -f modbus-sim; sleep 1
rm -f bench/data/*; mkdir -p bench/data
target/release/modbus-sim --devices 8 --points 1000 --fault-device 7 --fault-every 60 --fault-for 5 > bench/data/sim.log 2>&1 &
sleep 1
target/release/octavia-engine bench/config.json > bench/data/engine.log 2>&1 &
for ((m = 1; m <= DURATION_MIN; m++)); do
  sleep 60
  if (( m == DURATION_MIN / 2 )); then
    python3 bench/mcp_call.py sidecar_kill '{"id":"modbus"}' > bench/data/kill.json
  fi
  python3 bench/mcp_call.py node_health | python3 -c "import json,sys; d=json.load(sys.stdin); d['minute']=$m; print(json.dumps(d))" >> bench/data/health.jsonl
done
du -k bench/data/octavia.db* > bench/data/db_size.txt
pkill -f octavia-engine; pkill -f modbus-sim
echo done > bench/data/DONE
