# octavia.driver.host

Use one polling device with a 5 s scan group. The engine starts with an empty configuration. The portable starting set below omits machine-specific mount, interface and sensor names. Add those names exactly as sysinfo reports them. Core indexes start at zero.

| Address | Unit or meaning |
| --- | --- |
| `cpu.usage`, `cpu.core.<n>.usage` | Percent |
| `cpu.load1`, `cpu.load5`, `cpu.load15` | Unix load averages over 1, 5 and 15 minutes. Bad on Windows |
| `mem.total`, `mem.used`, `swap.total`, `swap.used` | Bytes |
| `mem.usage`, `swap.usage` | Percent |
| `disk.<mount>.total`, `disk.<mount>.used` | Bytes, used equals total minus available |
| `disk.<mount>.usage` | Percent |
| `disk.<mount>.read_bps`, `disk.<mount>.write_bps` | Bytes per second |
| `net.<iface>.rx_bps`, `net.<iface>.tx_bps` | Bytes per second |
| `temp.<sensor>` | °C |
| `uptime` | Seconds |
| `process.count` | Processes |
| `host.source` | String, one of `host`, `cgroup-v1`, `cgroup-v2` |

Missing metrics, reset counters and the first sample of each byte rate or quota-based CPU rate have Bad quality with the invalid value subcode. Ignore the placeholder value. Rates use elapsed monotonic time. A finite CPU quota normalizes aggregate CPU only. A finite memory limit replaces total and used memory with the limit and current consumption. Describe reports the source in the plugin parameter schema.

## Default device

The following channel comes from [default.json](default.json), a complete configuration used by the tests.

```json
{
  "id": "machine",
  "driver": "octavia.driver.host",
  "devices": [
    {
      "id": "host",
      "scanGroups": {
        "normal": "5s"
      },
      "points": [
        {
          "id": "cpu_usage",
          "name": "cpu.usage",
          "address": "cpu.usage",
          "type": "float",
          "scan": "normal"
        },
        {
          "id": "mem_total",
          "name": "mem.total",
          "address": "mem.total",
          "type": "int64",
          "scan": "normal"
        },
        {
          "id": "mem_used",
          "name": "mem.used",
          "address": "mem.used",
          "type": "int64",
          "scan": "normal"
        },
        {
          "id": "mem_usage",
          "name": "mem.usage",
          "address": "mem.usage",
          "type": "float",
          "scan": "normal"
        },
        {
          "id": "swap_usage",
          "name": "swap.usage",
          "address": "swap.usage",
          "type": "float",
          "scan": "normal"
        },
        {
          "id": "uptime",
          "name": "uptime",
          "address": "uptime",
          "type": "int64",
          "scan": "normal"
        },
        {
          "id": "process_count",
          "name": "process.count",
          "address": "process.count",
          "type": "int64",
          "scan": "normal"
        },
        {
          "id": "host_source",
          "name": "host.source",
          "address": "host.source",
          "type": "string",
          "scan": "normal"
        }
      ]
    }
  ]
}
```

## Verification

From the workspace root on Linux with a local Docker daemon, run
`cargo test --workspace --test m8 ac_m8_12_docker -- --ignored --nocapture`.
The test mounts the Linux executable into Ubuntu 24.04 with one CPU and 512 MiB of memory.
The Windows comparison covers memory and disk via PowerShell CIM. Linux also compares CPU and loopback traffic.

Run the one-hour supervisor test with
`cargo test --workspace --test m8 ac_m8_15_long -- --ignored --nocapture`.
Set `OCTAVIA_M8_15_MINUTES` to change its duration.
