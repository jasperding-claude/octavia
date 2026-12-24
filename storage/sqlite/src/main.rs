use chrono::{DateTime, NaiveDate};
use clap::Parser;
use octavia_sdk::{
    proto::{
        common::{self, Empty, OpenRequest, PluginInfo},
        storage::{storage_server::Storage, *},
    },
    sidecar, Value,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use tonic::{Request, Response, Status};

type Reply<T> = Result<Response<T>, Status>;
fn invalid(e: impl ToString) -> Status {
    Status::invalid_argument(e.to_string())
}
fn internal(e: impl ToString) -> Status {
    Status::internal(e.to_string())
}
#[derive(Default, Clone)]
struct Sqlite(Arc<Mutex<Option<Connection>>>);
impl Sqlite {
    async fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> Reply<T> {
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = db.lock().map_err(internal)?;
            let conn = guard
                .as_mut()
                .ok_or_else(|| Status::failed_precondition("Open required"))?;
            f(conn)
                .map(Response::new)
                .map_err(|e| match e.downcast::<Status>() {
                    Ok(s) => s,
                    Err(e) => internal(e),
                })
        })
        .await
        .map_err(internal)?
    }
}

#[tonic::async_trait]
impl Storage for Sqlite {
    async fn describe(&self, _: Request<Empty>) -> Reply<PluginInfo> {
        let params_schema = serde_json::json!({
            "type":"object",
            "properties":{
                "path":{"type":"string","minLength":1},
                "cacheMb":{"type":"integer","minimum":1,"maximum":2097151,"default":64}
            }
        });
        Ok(Response::new(PluginInfo {
            id: "octavia.storage.sqlite".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            sdk_version: env!("CARGO_PKG_VERSION").into(),
            language: "rust".into(),
            kind: "storage".into(),
            params_schema: params_schema.to_string(),
            ..Default::default()
        }))
    }
    async fn open(&self, r: Request<OpenRequest>) -> Reply<Empty> {
        let p: serde_json::Value =
            serde_json::from_str(&r.into_inner().params_json).map_err(invalid)?;
        let dir = p["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("expected resolved directory path"))?
            .to_owned();
        let mb = match p.get("cacheMb") {
            None => 64,
            Some(v) => v
                .as_u64()
                .filter(|v| (1..=2097151).contains(v))
                .ok_or_else(|| invalid("cacheMb"))?,
        };
        let db = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = db.lock().map_err(internal)?;
            std::fs::create_dir_all(&dir).map_err(internal)?;
            let path = std::path::Path::new(&dir).join("storage.db");
            let c = Connection::open(path).map_err(internal)?;
            c.execute_batch(&format!(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=NORMAL;
                 PRAGMA cache_size=-{};
                 PRAGMA temp_store=MEMORY;
                 PRAGMA mmap_size=0;",
                mb * 1024
            ))
            .map_err(internal)?;
            c.execute_batch(include_str!("schema.sql"))
                .map_err(internal)?;
            *db = Some(c);
            Ok(Response::new(Empty {}))
        })
        .await
        .map_err(internal)?
    }
    async fn write_batch(&self, r: Request<Batch>) -> Reply<Ack> {
        self.run(move |c| write(c, r.into_inner())).await
    }
    async fn query(&self, r: Request<QueryRequest>) -> Reply<QueryReply> {
        self.run(move |c| query(c, r.into_inner())).await
    }
    async fn query_events(&self, r: Request<EventQuery>) -> Reply<Events> {
        self.run(move |c| {
            let q = r.into_inner();
            if q.end_ms < q.start_ms {
                return Err(invalid("time range").into());
            }
            let mut stmt = c.prepare_cached(
                "SELECT id,ts,kind,source,severity,payload FROM events
                 WHERE ts>=? AND ts<? ORDER BY ts,rowid",
            )?;
            let events = stmt
                .query_map([q.start_ms, q.end_ms], |row| {
                    Ok(common::Event {
                        id: row.get(0)?,
                        ts: row.get(1)?,
                        kind: row.get(2)?,
                        source: row.get(3)?,
                        severity: row.get(4)?,
                        payload_json: row.get(5)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Events { events })
        })
        .await
    }
    async fn retain(&self, r: Request<Retention>) -> Reply<Empty> {
        self.run(move |c| {
            let before = r.into_inner().before_ms;
            let tx = c.transaction()?;
            for (table, start) in tables(&tx)? {
                if start + DAY <= before {
                    tx.execute_batch(&format!("DROP TABLE {table}"))?
                }
            }
            tx.execute("DELETE FROM events WHERE ts<?", [before])?;
            tx.commit()?;
            Ok(Empty {})
        })
        .await
    }
}
const DAY: i64 = 86_400_000;
fn tables(c: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut s = c.prepare("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name")?;
    let mut out = vec![];
    for name in s.query_map([], |r| r.get::<_, String>(0))? {
        let name = name?;
        if let Some(("samples" | "strings", day)) = name.split_once('_') {
            if day.len() == 8 && day.bytes().all(|x| x.is_ascii_digit()) {
                if let Some(ts) = NaiveDate::parse_from_str(day, "%Y%m%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                {
                    out.push((name, ts.and_utc().timestamp_millis()));
                }
            }
        }
    }
    Ok(out)
}

fn day_table(c: &Connection, day: i64, text: bool) -> anyhow::Result<String> {
    let date = DateTime::from_timestamp_millis(day.saturating_mul(DAY))
        .ok_or_else(|| invalid("timestamp"))?
        .format("%Y%m%d")
        .to_string();
    if date.len() != 8 {
        return Err(invalid("year outside 0000..9999").into());
    }
    let (prefix, columns) = if text {
        ("strings", "value TEXT, -- Reading, arbitrary UTF-8 text.")
    } else {
        (
            "samples",
            "value REAL, -- Engineering reading, IEEE double (NULL for NaN) or boolean 0/1.
 ivalue INTEGER, -- Exact signed 64-bit integer reading, otherwise NULL.
 kind INTEGER, -- Value type, 1 double, 2 integer, 3 boolean.",
        )
    };
    let table = format!("{prefix}_{date}");
    c.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (
 -- Observations for UTC day {date}, one row per stored sample.
 point INTEGER, -- Dictionary reference, positive points.id.
 ts INTEGER, -- Source time, signed Unix milliseconds UTC within this day.
 {columns}
 quality INTEGER, -- SDK quality bits, 0 through 49151.
 server_ts INTEGER, -- Receipt time, signed Unix milliseconds UTC.
 handle INTEGER -- Original process handle, unsigned 32-bit.
 );
 CREATE INDEX IF NOT EXISTS idx_{table} ON {table}(point,ts);"
    ))?;
    Ok(table)
}
fn write(c: &mut Connection, b: Batch) -> anyhow::Result<Ack> {
    if b.sequence == 0 {
        return Err(invalid("sequence starts at 1").into());
    }
    let tx = c.transaction()?;
    let applied: u64 = tx
        .query_row(
            "SELECT value FROM meta WHERE key='applied_sequence'",
            [],
            |r| r.get::<_, String>(0),
        )?
        .parse()?;
    if applied >= b.sequence {
        return Ok(Ack {
            persisted_sequence: applied,
        });
    }
    let mut inserts = HashMap::new();
    let mut find = tx.prepare_cached("SELECT id FROM points WHERE point_id=?")?;
    let mut insert = tx.prepare_cached("INSERT INTO points(point_id) VALUES(?)")?;
    for item in b.samples {
        let id = item.point_id;
        if id.is_empty() {
            return Err(invalid("empty point id").into());
        }
        let s =
            octavia_sdk::Sample::try_from(item.sample.ok_or_else(|| invalid("missing sample"))?)
                .map_err(invalid)?;
        let point: i64 = match find.query_row([&id], |r| r.get(0)).optional()? {
            Some(p) => p,
            None => {
                insert.execute([id])?;
                tx.last_insert_rowid()
            }
        };
        let day = s.source_ts.div_euclid(DAY);
        let text = matches!(s.value, Value::Str(_));
        let stmt = match inserts.entry((day, text)) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let table = day_table(&tx, day, text)?;
                let fields = if text {
                    "?,?,?,?,?,?"
                } else {
                    "?,?,?,?,?,?,?,?"
                };
                e.insert(tx.prepare_cached(&format!("INSERT INTO {table} VALUES({fields})"))?)
            }
        };
        let quality = common::Quality::from(s.quality).bits;
        let (v, i, k) = match s.value {
            Value::Str(t) => {
                stmt.execute(params![
                    point,
                    s.source_ts,
                    t,
                    quality,
                    s.server_ts,
                    s.point
                ])?;
                continue;
            }
            Value::I64(i) => (None, Some(i), 2),
            Value::F64(x) => (Some(x), None, 1),
            Value::Bool(x) => (Some(u8::from(x) as f64), None, 3),
        };
        stmt.execute(params![
            point,
            s.source_ts,
            v,
            i,
            k,
            quality,
            s.server_ts,
            s.point
        ])?;
    }
    drop((inserts, find, insert));
    for e in b.events {
        octavia_sdk::Event::try_from(e.clone()).map_err(invalid)?;
        tx.prepare_cached("INSERT OR IGNORE INTO events VALUES(?,?,?,?,?,?)")?
            .execute(params![
                e.id,
                e.ts,
                e.kind,
                e.source,
                e.severity,
                e.payload_json
            ])?;
    }
    tx.execute(
        "UPDATE meta SET value=? WHERE key='applied_sequence'",
        [b.sequence.to_string()],
    )?;
    tx.commit()?;
    Ok(Ack {
        persisted_sequence: b.sequence,
    })
}

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = sidecar::Args::parse();
    let _guard = sidecar::init_logging(args.log_level).map_err(anyhow::Error::from_boxed)?;
    sidecar::serve_storage(Sqlite::default(), args.listen).await
}

// SQL reduces each day independently. Keep sums and counts so a bucket
// spanning midnight is weighted by observations, not by days.
#[derive(Default)]
struct Bucket {
    row: Row,
    sum: f64,
    count: u64,
}
fn query(c: &Connection, mut q: QueryRequest) -> anyhow::Result<QueryReply> {
    let width = i128::from(q.end_ms) - i128::from(q.start_ms);
    if width <= 0 {
        return Err(invalid("time range").into());
    }
    if q.buckets == Some(0) {
        return Err(invalid("zero buckets").into());
    }
    let tables = tables(c)?;
    let mut rows = vec![];
    q.point_ids.sort();
    q.point_ids.dedup();
    for id in q.point_ids {
        let Some(point) = c
            .prepare_cached("SELECT id FROM points WHERE point_id=?")?
            .query_row([&id], |r| r.get::<_, i64>(0))
            .optional()?
        else {
            continue;
        };
        let mut groups = BTreeMap::<i64, Bucket>::new();
        let begin = rows.len();
        for (table, start) in &tables {
            if *start >= q.end_ms || start + DAY <= q.start_ms {
                continue;
            }
            let text = table.starts_with("strings");
            let values = if text {
                "value,NULL,4"
            } else {
                "value,ivalue,kind"
            };
            let filter = "point=?1 AND ts>=?2 AND ts<?3";
            let sql = if let Some(n) = q.buckets {
                let x = if text {
                    "NULL"
                } else {
                    "coalesce(value,ivalue)"
                };
                format!("WITH buckets AS (SELECT CAST((ts-?2)*{n}/{width} AS INTEGER) AS slot,
 min({x}) AS lo,max({x}) AS hi,total({x}) AS total_value,count({x}) AS n,max(ts) AS latest
 FROM {table} WHERE {filter} GROUP BY slot)
 SELECT ts,server_ts,quality,handle,{values},slot,lo,hi,total_value,n FROM buckets JOIN {table}
 ON rowid=(SELECT rowid FROM {table} WHERE point=?1 AND ts=latest ORDER BY rowid DESC LIMIT 1) ORDER BY slot")
            } else {
                format!("SELECT ts,server_ts,quality,handle,{values} FROM {table} WHERE {filter} ORDER BY ts,rowid")
            };
            let mut stmt = c.prepare_cached(&sql)?;
            let mut result = stmt.query([point, q.start_ms, q.end_ms])?;
            while let Some(r) = result.next()? {
                let value = match r.get::<_, i32>(6)? {
                    1 => Value::F64(r.get::<_, Option<f64>>(4)?.unwrap_or(f64::NAN)),
                    2 => Value::I64(r.get(5)?),
                    3 => Value::Bool(r.get::<_, f64>(4)? != 0.),
                    _ => Value::Str(r.get(4)?),
                };
                let last = common::Sample {
                    source_ts: r.get(0)?,
                    server_ts: r.get(1)?,
                    quality: Some(common::Quality { bits: r.get(2)? }),
                    point: r.get(3)?,
                    value: Some(value.into()),
                };
                if let Some(n) = q.buckets {
                    let slot = r.get::<_, i64>(7)?.min(i64::from(n) - 1);
                    let b = groups.entry(slot).or_default();
                    let row = &mut b.row;
                    row.point_id.clone_from(&id);
                    row.bucket_start_ms = Some(
                        (i128::from(q.start_ms) + i128::from(slot) * width / i128::from(n)) as i64,
                    );
                    if row
                        .last
                        .as_ref()
                        .is_none_or(|s| s.source_ts <= last.source_ts)
                    {
                        row.last = Some(last)
                    }
                    if let Some(lo) = r.get::<_, Option<f64>>(8)? {
                        let hi: f64 = r.get(9)?;
                        row.min = Some(row.min.unwrap_or(lo).min(lo));
                        row.max = Some(row.max.unwrap_or(hi).max(hi));
                        b.sum += r.get::<_, f64>(10)?;
                        b.count += r.get::<_, u64>(11)?;
                        row.avg = Some(b.sum / b.count as f64);
                    }
                } else {
                    rows.push(Row {
                        point_id: id.clone(),
                        last: Some(last),
                        ..Default::default()
                    })
                }
            }
        }
        rows[begin..].sort_by_key(|r| r.last.as_ref().map(|s| s.source_ts));
        rows.extend(groups.into_values().map(|b| b.row));
    }
    Ok(QueryReply { rows })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
