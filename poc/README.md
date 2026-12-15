# Octavia PoC: Rust core + multi-language drivers

Proof of concept for the architecture in `docs/architecture.md`: a Rust engine core,
drivers as gRPC sidecars (Rust and C#), processing operators as WebAssembly, SQLite
history and an MCP management interface. It is a feasibility test, not product code.

## Layout

| Path | What it is |
| --- | --- |
| `proto/driver.proto` | Sidecar driver contract (gRPC), shared by all driver languages |
| `crates/octavia-proto` | Generated Rust gRPC code |
| `crates/octavia-core` | Engine core: sidecar supervisor, per-device scan tasks, Wasm pipeline, SQLite writer, stats |
| `crates/octavia-engine` | Engine binary and MCP server (official Rust SDK `rmcp`, Streamable HTTP at `/mcp`) |
| `drivers/modbus-sidecar` | Modbus TCP driver in Rust (tokio-modbus), batched register reads, reconnect |
| `tools/modbus-sim` | Modbus TCP device simulator with fault injection |
| `processors/scale-deadband` | Processing operator compiled to `wasm32-unknown-unknown` (v1, v2 and a deliberately broken "runaway" build) |
| `dotnet/DriverHost` | C# driver host (.NET 10, gRPC). `Prototype/` holds the prototype's `IDriver`, models and `SimulatorDriver` compiled unchanged |
| `bench/` | Config generator, minimal MCP client, soak script |

## Build

```bash
# Rust (1.97+)
rustup target add wasm32-unknown-unknown
cargo build --release
mkdir -p processors/build
(cd processors/scale-deadband && \
  cargo build --release --target wasm32-unknown-unknown && cp target/wasm32-unknown-unknown/release/scale_deadband.wasm ../build/scale_deadband_v1.wasm && \
  cargo build --release --target wasm32-unknown-unknown --features v2 && cp target/wasm32-unknown-unknown/release/scale_deadband.wasm ../build/scale_deadband_v2.wasm && \
  cargo build --release --target wasm32-unknown-unknown --features runaway && cp target/wasm32-unknown-unknown/release/scale_deadband.wasm ../build/scale_deadband_runaway.wasm)
# C# driver host (.NET 10 SDK)
(cd dotnet/DriverHost && dotnet publish -c Release -o ../out)
```

## Run

```bash
python3 bench/gen_config.py > bench/config.json      # 8 Modbus + 2 C# devices x 1000 points
target/release/modbus-sim --devices 8 --points 1000 --fault-device 7 --fault-every 60 --fault-for 5 &
target/release/octavia-engine bench/config.json &
python3 bench/mcp_call.py --list
python3 bench/mcp_call.py node_health
python3 bench/mcp_call.py read_latest '{"device":"press-01","limit":5}'
python3 bench/mcp_call.py query_history '{"device":"press-02","point":5,"seconds":30}'
python3 bench/mcp_call.py processor_reload '{"path":"processors/build/scale_deadband_v2.wasm"}'
python3 bench/mcp_call.py sidecar_kill '{"id":"modbus"}'
DURATION_MIN=60 bench/soak.sh                         # soak test, results in bench/data/
```

## Simplifications versus the design

- Sidecars use loopback TCP instead of Unix domain sockets / named pipes.
- No plugin packages, signatures, config versioning, MQTT sink or client app.
- Points are generated from a compact spec; one scan group per device.
- Results and the soak duration are reported in `docs/architecture.md`, section 13.
