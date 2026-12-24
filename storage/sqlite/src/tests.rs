use super::*;
use serde_json::json;
use tonic::Code;
use Request as Req;

async fn open() -> (Sqlite, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let sql = Sqlite::default();
    sql.open(Req::new(OpenRequest {
        params_json: json!({"path":dir.path()}).to_string(),
    }))
    .await
    .unwrap();
    (sql, dir)
}
fn sample(id: &str, ts: i64, value: Value) -> StoredSample {
    StoredSample {
        point_id: id.into(),
        sample: Some(common::Sample {
            point: 0,
            source_ts: ts,
            server_ts: ts + 1,
            value: Some(value.into()),
            quality: Some(common::Quality { bits: 42 }),
        }),
    }
}
fn request() -> QueryRequest {
    QueryRequest {
        point_ids: vec!["a".into(), "b".into()],
        start_ms: 0,
        end_ms: 2 * DAY,
        buckets: None,
    }
}
fn batch() -> Batch {
    Batch {
        sequence: 1,
        samples: vec![
            sample("a", 1, Value::I64(i64::MAX)),
            sample("a", DAY, Value::Bool(true)),
            sample("b", 0, Value::Str("A".into())),
            sample("b", DAY, Value::Str("B".into())),
        ],
        events: [DAY, 1]
            .into_iter()
            .enumerate()
            .map(|(i, ts)| common::Event {
                id: format!("10000000-0000-4000-8000-00000000000{i}"),
                ts,
                kind: 1,
                severity: 2,
                source: "d".into(),
                payload_json: "{}".into(),
            })
            .collect(),
    }
}
#[tokio::test]
async fn describe_open_and_preconditions() {
    let sql = Sqlite::default();
    assert_eq!(
        sql.describe(Req::new(Empty {}))
            .await
            .unwrap()
            .into_inner()
            .id,
        "octavia.storage.sqlite"
    );
    for params in ["{", "{}", "{\"cacheMb\":-1,\"path\":\"bad\"}"] {
        assert_eq!(
            sql.open(Req::new(OpenRequest {
                params_json: params.into()
            }))
            .await
            .unwrap_err()
            .code(),
            Code::InvalidArgument
        );
    }
    for status in [
        sql.query(Req::new(request())).await.unwrap_err(),
        sql.write_batch(Req::new(batch())).await.unwrap_err(),
        sql.query_events(Req::new(EventQuery::default()))
            .await
            .unwrap_err(),
        sql.retain(Req::new(Retention::default()))
            .await
            .unwrap_err(),
    ] {
        assert_eq!(status.code(), Code::FailedPrecondition)
    }
}
#[tokio::test]
async fn write_batch_query_and_idempotence() {
    let (sql, _dir) = open().await;
    let mut input = batch();
    input.samples[0].sample.as_mut().unwrap().point = 7;
    let mut bad = batch();
    bad.samples[1].sample = None;
    assert_eq!(
        sql.write_batch(Req::new(bad)).await.unwrap_err().code(),
        Code::InvalidArgument
    );
    for _ in 0..2 {
        assert_eq!(
            sql.write_batch(Req::new(input.clone()))
                .await
                .unwrap()
                .into_inner()
                .persisted_sequence,
            1
        )
    }
    let get = async |q| sql.query(Req::new(q)).await.unwrap().into_inner().rows;
    let rows = get(request()).await;
    assert_eq!(rows.len(), 4);
    for (row, s) in rows.iter().zip(batch().samples) {
        assert_eq!(row.last, s.sample)
    }
    assert!(get(QueryRequest {
        point_ids: vec!["unknown".into()],
        ..request()
    })
    .await
    .is_empty());
    let rows = get(QueryRequest {
        buckets: Some(1),
        ..request()
    })
    .await;
    assert_eq!(rows[1].last, batch().samples[3].sample);
    assert!(rows[1].avg.is_none());
    for q in [
        QueryRequest {
            end_ms: -1,
            ..request()
        },
        QueryRequest {
            buckets: Some(0),
            ..request()
        },
    ] {
        assert_eq!(
            sql.query(Req::new(q)).await.unwrap_err().code(),
            Code::InvalidArgument
        )
    }
}
#[test]
fn legacy_day_tables_support_queries_and_new_writes() {
    let mut c = Connection::open_in_memory().unwrap();
    c.execute_batch(include_str!("schema.sql")).unwrap();
    c.execute_batch(
        "
        INSERT INTO points VALUES(1,'a'),(2,'b');
        CREATE TABLE samples_19700101(point INTEGER, ts INTEGER, value REAL, ivalue INTEGER,
            kind INTEGER, quality INTEGER, server_ts INTEGER, handle INTEGER);
        CREATE TABLE strings_19700101(point INTEGER, ts INTEGER, value TEXT,
            quality INTEGER, server_ts INTEGER, handle INTEGER);
        INSERT INTO samples_19700101 VALUES(1,2,3.5,NULL,1,42,3,88);
        INSERT INTO strings_19700101 VALUES(2,2,'old',42,3,99);
    ",
    )
    .unwrap();
    write(&mut c, batch()).unwrap();
    for buckets in [None, Some(1)] {
        let rows = query(
            &c,
            QueryRequest {
                end_ms: DAY,
                buckets,
                ..request()
            },
        )
        .unwrap()
        .rows;
        assert_eq!(rows.len(), if buckets.is_some() { 2 } else { 4 });
        assert_eq!(
            rows[rows.len() / 2 - 1].last,
            sample("a", 2, Value::F64(3.5)).sample
        );
        assert_eq!(
            rows.last().unwrap().last,
            sample("b", 2, Value::Str("old".into())).sample
        );
    }
}
#[tokio::test]
async fn ac_g6_sqlite_schema_comments() {
    let (sql, _dir) = open().await;
    sql.write_batch(Req::new(batch())).await.unwrap();
    sql.run(|c| {
        let mut s = c.prepare("SELECT name,sql FROM sqlite_schema WHERE type='table'")?;
        let mut n = 0;
        for entry in s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (name, ddl) = entry?;
            assert!(ddl.lines().any(|l| l.trim().starts_with("-- ")), "{ddl}");
            for col in c
                .prepare(&format!("PRAGMA table_info({name})"))?
                .query_map([], |r| r.get::<_, String>(1))?
            {
                let col = col?;
                assert_ne!(col, "handle");
                assert!(
                    ddl.lines()
                        .any(|l| l.split_whitespace().next() == Some(&col)
                            && l.split_once("-- ")
                                .is_some_and(|(_, s)| !s.trim().is_empty())),
                    "{col}: {ddl}"
                );
            }
            n += 1;
        }
        assert_eq!(n, 7);
        Ok(())
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn ac_m6_07_retain_and_query_events() {
    let (sql, _dir) = open().await;
    sql.write_batch(Req::new(batch())).await.unwrap();
    let events = async |end_ms| {
        sql.query_events(Req::new(EventQuery {
            start_ms: 0,
            end_ms,
        }))
        .await
    };
    assert_eq!(events(-1).await.unwrap_err().code(), Code::InvalidArgument);
    assert_eq!(events(2 * DAY).await.unwrap().into_inner().events[0].ts, 1);
    sql.retain(Req::new(Retention { before_ms: DAY }))
        .await
        .unwrap();
    assert_eq!(
        events(2 * DAY).await.unwrap().into_inner().events,
        vec![batch().events[0].clone()]
    );
    assert_eq!(
        sql.query(Req::new(request()))
            .await
            .unwrap()
            .into_inner()
            .rows
            .len(),
        2
    );
    sql.run(|c| {
        assert_eq!(
            tables(c)?,
            vec![
                ("samples_19700102".into(), DAY),
                ("strings_19700102".into(), DAY)
            ]
        );
        Ok(())
    })
    .await
    .unwrap();
}
async fn downsample() -> std::time::Duration {
    let (sql, _dir) = open().await;
    let start = DAY / 2 + 1234;
    let mut reference = vec![vec![]; 1000];
    let mut b = Batch {
        sequence: 1,
        ..Default::default()
    };
    for i in 0..86400 {
        let ts = start + i * 1000;
        let x = ((i * 37) % 101) as f64;
        reference[(i * 1000 / 86400) as usize].push((ts, x));
        for id in ["a", "b"] {
            b.samples.push(sample(id, ts, Value::F64(x)))
        }
        if b.samples.len() == 5000 || i == 86399 {
            let seq = b.sequence;
            sql.write_batch(Req::new(b)).await.unwrap();
            b = Batch {
                sequence: seq + 1,
                ..Default::default()
            };
        }
    }
    let at = std::time::Instant::now();
    let rows = sql
        .query(Req::new(QueryRequest {
            start_ms: start,
            end_ms: start + DAY,
            buckets: Some(1000),
            ..request()
        }))
        .await
        .unwrap()
        .into_inner()
        .rows;
    let elapsed = at.elapsed();
    eprintln!("M6-06 172800 samples, {} rows in {elapsed:?}", rows.len());
    assert_eq!(rows.len(), 2000);
    for (i, row) in rows.iter().enumerate() {
        let slot = i % 1000;
        let vals = &reference[slot];
        let (ts, x) = *vals.last().unwrap();
        assert_eq!(row.bucket_start_ms, Some(start + slot as i64 * 86400));
        assert_eq!(row.last, sample("a", ts, Value::F64(x)).sample);
        assert_eq!(row.min, vals.iter().map(|v| v.1).reduce(f64::min));
        assert_eq!(row.max, vals.iter().map(|v| v.1).reduce(f64::max));
        assert_eq!(
            row.avg,
            Some(vals.iter().map(|v| v.1).sum::<f64>() / vals.len() as f64)
        );
    }
    elapsed
}
#[tokio::test]
async fn ac_m6_06_buckets() {
    downsample().await;
}
#[tokio::test]
#[ignore = "release latency"]
async fn ac_m6_06_release() {
    assert!(downsample().await < std::time::Duration::from_millis(500))
}
