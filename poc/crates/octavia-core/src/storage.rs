//! SQLite history store on its own OS thread. Rows arrive over a channel and are
//! committed in one transaction per second; old rows are pruned by retention.

use std::{
    sync::{atomic::Ordering::Relaxed, mpsc, Arc},
    time::{Duration, Instant},
};

use rusqlite::{params, Connection};

use crate::stats::Stats;

#[derive(Clone, Copy)]
pub struct Row {
    pub handle: u32,
    pub ts_ms: i64,
    pub value: f64,
    pub quality: u32,
}

pub fn open(path: &str) -> anyhow::Result<Connection> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS samples(handle INTEGER NOT NULL, ts INTEGER NOT NULL, value REAL, quality INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS samples_handle_ts ON samples(handle, ts);",
    )?;
    Ok(conn)
}

pub fn spawn_writer(path: String, retention_s: i64, stats: Arc<Stats>) -> anyhow::Result<mpsc::SyncSender<Vec<Row>>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<Row>>(256);
    let mut conn = open(&path)?;
    std::thread::Builder::new().name("storage".into()).spawn(move || {
        let mut pending: Vec<Row> = Vec::new();
        let mut last_commit = Instant::now();
        let mut last_prune = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(rows) => pending.extend(rows),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if last_commit.elapsed() >= Duration::from_secs(1) && !pending.is_empty() {
                let n = pending.len() as u64;
                let res = (|| -> rusqlite::Result<()> {
                    let tx = conn.transaction()?;
                    {
                        let mut st = tx.prepare_cached("INSERT INTO samples(handle, ts, value, quality) VALUES (?1, ?2, ?3, ?4)")?;
                        for r in &pending {
                            st.execute(params![r.handle, r.ts_ms, r.value, r.quality])?;
                        }
                    }
                    tx.commit()
                })();
                match res {
                    Ok(()) => { stats.samples_stored.fetch_add(n, Relaxed); }
                    Err(e) => tracing::error!("sqlite write failed: {e}"),
                }
                pending.clear();
                last_commit = Instant::now();
            }
            if last_prune.elapsed() >= Duration::from_secs(30) {
                let cutoff = crate::now_ms() - retention_s * 1000;
                if let Err(e) = conn.execute("DELETE FROM samples WHERE ts < ?1", params![cutoff]) {
                    tracing::error!("sqlite prune failed: {e}");
                }
                last_prune = Instant::now();
            }
        }
    })?;
    Ok(tx)
}

/// Read-only history query on a separate connection (WAL allows concurrent readers).
pub fn query(path: &str, handle: u32, since_ms: i64, limit: u32) -> anyhow::Result<Vec<Row>> {
    let conn = Connection::open(path)?;
    let mut st = conn.prepare("SELECT handle, ts, value, quality FROM samples WHERE handle = ?1 AND ts >= ?2 ORDER BY ts DESC LIMIT ?3")?;
    let rows = st
        .query_map(params![handle, since_ms, limit], |r| {
            Ok(Row { handle: r.get(0)?, ts_ms: r.get(1)?, value: r.get::<_, Option<f64>>(2)?.unwrap_or(f64::NAN), quality: r.get(3)? })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
