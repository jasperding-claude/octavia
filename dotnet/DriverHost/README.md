# Octavia.DriverHost

Install the .NET 10 SDK to build and the ASP.NET Core 10 shared runtime to run
the framework-dependent apphost. From the repository root, run

```sh
dotnet build dotnet/dotnet.slnx -warnaserror
dotnet test dotnet/dotnet.slnx
dotnet publish dotnet/DriverHost -c Release -r linux-x64 --self-contained false -p:PublishReadyToRun=true -o plugins/octavia.driver.dotnet/0.1.0
```

Choose the deployment RID from `linux-x64`, `linux-arm64` and `win-x64`.
Publish each platform into a clean directory. The output includes plugin.json
and the executable (with .exe on Windows). Use dev mode for local unsigned
packages and sign the plugin before deployment.

The Rust M8 tests use an absolute `OCTAVIA_DOTNET_HOST_DIR` pointing to this
output, or publish the local RID to `target/dotnet` when unset. They skip if
dotnet is absent from PATH. Run the one-hour check with
`cargo test --workspace --test m8 ac_m8_08_full -- --ignored --nocapture`.
Set `OCTAVIA_M8_08_MINUTES` to a positive whole number to change the duration.

## Device configuration

Use channel driver `octavia.driver.dotnet` and device parameters like

```json
{"driver":"Simulator","heapLimitMb":256}
```

The engine merges channel defaults with device parameters. The driver name
is case insensitive. The simulator polls nonempty addresses and uses point
names such as temp, press, flow, speed, level and switch to choose a waveform.
Types include float, double, f64, int, i64 and bool. Writes and subscriptions
return Unimplemented.

Devices sharing a resolved plugin version share one process. Explicit
heapLimitMb values must agree. The engine converts MiB to hexadecimal bytes
for DOTNET_GCHeapHardLimit and restarts the host if the setting changes.
Without an override the managed heap limit is 256 MiB. Supervisor RSS includes
native allocations too. The supervisor starts the host with `--listen PATH`
and probes Describe over local HTTP/2. Optional `--log-level` accepts trace,
debug, info (default), warn or error. Logs go to stderr as JSON lines.

## Adding a prototype driver

Implement IDriver in Drivers.cs or a sibling file. Register a constructor
in DriverFactory.Registry under the prototype type name. Parse connection
parameters during construction and release resources on Dispose. Clone the
JsonElement if retaining it. Each open creates one instance per device.
The engine schedules reads, so omit the prototype collection loop.
Move point validation into shared driver metadata when adding a second type.
ValidateAddress has no device ID. For network I/O, extend the current
synchronous simulator interface with cancellable async operations and
per-session synchronization before introducing blocking work. Extend Describe
and the Write or Subscribe handlers for new capabilities and add xUnit cases
in DriverHost.Tests.
