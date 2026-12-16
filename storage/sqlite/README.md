# SQLite history

Package the `octavia-storage-sqlite` executable with `plugin/plugin.json` in
`octavia.storage.sqlite/0.1.0/`. On Windows use the executable with its .exe
extension.

```yaml
storage:
  - id: local
    plugin: octavia.storage.sqlite
    retention: 7d
    params:
      cacheMb: 64
engine:
  buffer:
    capacityBytes: 1073741824
    segmentBytes: 67108864
    spillAfter: 2s
```

The engine supplies a default directory of `<data_dir>/storage/<id>` to
Open. Set `params.path` to override it. Give each instance its own directory.
SQLite stores `storage.db` there with a default 64 MiB page cache.
Retention runs on open and hourly. It removes complete UTC days of samples
and individual expired events.

Points default to `priority: normal` and `storage: {mode: all}`.
Use `{mode: on-change, deadband: 0.1}` for an absolute threshold (default
zero), `{mode: sample, period: 5s}` for UTC epoch-aligned sampling, or
`{mode: alarm-only}` for alarm intervals including the return to normal.

Each instance defaults to a 1 GiB disk budget, 64 MiB segments and a
two-second memory window. The writer syncs spilled data on segment roll,
once per second and on shutdown. The cursor is checkpointed atomically
once per second when changed and on shutdown. Sequence reservations in
`<data_dir>/sequences/<id>` survive removal of the instance WAL. After a
crash unused reserved numbers are skipped. A crash can lose unacknowledged
memory-only samples. Replay of a committed batch is safe because the
database updates its sequence in the same transaction as the rows.
