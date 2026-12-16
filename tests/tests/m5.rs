#![allow(clippy::unwrap_used)]
mod wasm_fixture;
use octavia_config::{parse_value, StaticCatalog};
use octavia_core::{AlarmError, AlarmState::*, Core, Policy};
use octavia_plugin_host::PluginCatalog;
use octavia_sdk::{EventKind, Quality, Severity, Value};
use serde_json::json;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;

fn now() -> i64 {
    SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64
}

#[tokio::test]
async fn ac_m5_01_m5_02_m5_03_m5_04_m5_05_m5_06() {
    let (tmp, catalog) = wasm_fixture::simulator(&["alarm", "freeze", "spike"]).await;
    let mut schemas = StaticCatalog::default();
    for plugin in &catalog.plugins {
        schemas
            .schemas
            .entry(plugin.manifest.id.clone())
            .or_default()
            .insert(plugin.manifest.version.clone(), json!({}));
    }
    let doc=parse_value(json!({"version":1,"node":{"id":"node"},
 "channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":[{"id":"d","scanGroups":{"a":"30ms"},
 "params":{"faults":[
 {"type":"limit","points":["const(v=0)"],"value":20,"for":"1h"},
 {"type":"limit","points":["const(v=1)"],"value":10,"for":"500ms"},
 {"type":"limit","points":["const(v=1)"],"value":8,"start":"500ms","for":"500ms"},
 {"type":"freeze","points":["sine()"],"for":"1h"},
 {"type":"spike","points":["const(v=2)"],"magnitude":100,"every":"300ms","for":"200ms"}]},
 "points":[
 {"id":"a","name":"a","type":"float","address":"const(v=0)","scan":"a","pipeline":[{"use":"alarm","h":10,"hh":20,"delayHh":"100ms","severityH":"Critical","message":"hot"}]},
 {"id":"b","name":"b","type":"float","address":"const(v=1)","scan":"a","pipeline":[{"use":"alarm","h":10,"deadband":2}]},
 {"id":"c","name":"c","type":"float","address":"sine()","scan":"a","pipeline":[{"use":"freeze","duration_ms":100}]},
 {"id":"d1","name":"d1","type":"float","address":"const(v=2)","scan":"a","pipeline":[{"use":"spike","max_jump":5}]}
 ]}]}]}),&schemas).unwrap();
    let (tx, _rx) = mpsc::channel(64);
    let core = Core::start(
        doc.clone(),
        catalog,
        tmp.path().into(),
        tx.clone(),
        Default::default(),
    )
    .await
    .unwrap();
    let mut sub = core.subscribe_events();
    let feed = core.bus.subscribe(128, Policy::DropOldest);
    let mut frozen = false;
    let mut spike = false;
    let mut held = false;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let s = feed.receiver.recv().await.unwrap();
            if Some(s.point) == core.handle("c") {
                frozen |= s.quality == Quality::uncertain(Quality::FROZEN)
            }
            if Some(s.point) == core.handle("d1") {
                spike |=
                    s.quality == Quality::uncertain(Quality::SPIKE) && s.value == Value::F64(2.)
            }
            if Some(s.point) == core.handle("b") && s.value == Value::F64(9.) {
                held |= s.flags == 4
                    && core
                        .alarms()
                        .iter()
                        .any(|a| a.id == "b/H" && a.state == Active)
            }
            if frozen
                && spike
                && held
                && core
                    .alarms()
                    .iter()
                    .any(|a| a.id == "b/H" && a.state == Cleared)
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    let events = core.recent_events(Some(EventKind::Alarm));
    assert!(events
        .iter()
        .any(|e| e.payload["alarmId"] == "a/H" && e.severity == Severity::Critical));
    assert!(events.iter().any(|e| e.payload["newState"] == "Pending"));
    assert_eq!(
        core.alarms().iter().filter(|a| a.state == Active).count(),
        2
    );
    core.ack("b/H", "op").await.unwrap();
    assert!(matches!(
        core.ack("b/H", "op").await,
        Err(AlarmError::Invalid)
    ));
    assert!(matches!(
        core.ack("x", "op").await,
        Err(AlarmError::Unknown)
    ));
    assert!(core.shelve("a/H", 0, "op").await.is_err());
    assert!(core.unshelve("a/H", "op").await.is_err());
    core.shelve("a/H", now() + 100, "op").await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let e = sub.recv().await.unwrap();
            if e.payload["action"] == "unshelve" {
                assert_eq!(e.payload["actor"], "system");
                break;
            }
        }
    })
    .await
    .unwrap();
    core.shelve("a/H", now() + 60000, "op").await.unwrap();
    core.ack("a/H", "alice").await.unwrap();
    let file = tokio::fs::read_to_string(tmp.path().join("alarms.json"))
        .await
        .unwrap();
    assert!(file.contains("alice"));
    core.shutdown().await;
    let root = tmp.path().join("plugins");
    let catalog =
        tokio::task::spawn_blocking(move || PluginCatalog::scan_with_dev_mode(root, true))
            .await
            .unwrap();
    let core = Core::start(doc, catalog, tmp.path().into(), tx, Default::default())
        .await
        .unwrap();
    let rows = core.alarms();
    assert_eq!(rows[0].state, Acknowledged);
    assert_eq!(rows[0].acked_by.as_deref(), Some("alice"));
    assert_eq!(rows[1].state, Active);
    core.unshelve("a/H", "bob").await.unwrap();
    assert!(core
        .recent_events(None)
        .iter()
        .any(|e| e.payload["actor"] == "bob"));
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ac_m5_07_alarm_load_does_not_stall_scan() {
    let (tmp, catalog) = wasm_fixture::simulator(&["alarm"]).await;
    let mut schemas = StaticCatalog::default();
    for plugin in &catalog.plugins {
        schemas
            .schemas
            .entry(plugin.manifest.id.clone())
            .or_default()
            .insert(plugin.manifest.version.clone(), json!({}));
    }
    let faults: Vec<_> = (0..15)
        .map(|k| json!({"type":"limit","value":20,"start":format!("{}s",1+4*k),"for":"2s"}))
        .collect();
    let devices:Vec<_>=(0..10).map(|d|{
        let points:Vec<_>=(0..100).map(|p|{
            let id=format!("p{d}_{p}");
            json!({"id":id,"name":id,"type":"float","address":format!("const(v=-{p})"),"scan":"a","pipeline":[{"use":"alarm","h":10}]})
        }).collect();
        json!({"id":format!("d{d}"),"scanGroups":{"a":"1s"},"params":{"faults":faults},"points":points})
    }).collect();
    let doc=parse_value(json!({"version":1,"node":{"id":"node"},"channels":[{"id":"ch","driver":"octavia.driver.simulator","devices":devices}]}),&schemas).unwrap();
    let (tx, mut rx) = mpsc::channel(40000);
    let core = Core::start(doc, catalog, tmp.path().into(), tx, Default::default())
        .await
        .unwrap();
    core.set_alarm_save_delay_ms(50);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !core.stats().values().all(|s| s.total.samples >= 100) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let baseline = core.stats();
    tokio::time::sleep(Duration::from_secs(60)).await;
    let stats = core.stats();
    assert_eq!(core.event_lagged(), 0);
    let mut counts = std::collections::HashMap::new();
    while let Ok(e) = rx.try_recv() {
        if e.kind == EventKind::Alarm {
            let n = counts.entry(e.source).or_insert(0usize);
            assert_eq!(
                e.payload["newState"],
                if *n % 2 == 0 { "Active" } else { "Cleared" }
            );
            *n += 1;
        }
    }
    let transitions = counts.values().sum::<usize>();
    let saves = core.alarm_saves();
    println!(
        "{transitions} transitions, {saves} saves, {} merged batches",
        core.alarm_merged_batches()
    );
    for d in 0..10 {
        let id = format!("d{d}");
        let n = stats[&id].total.samples - baseline[&id].total.samples;
        println!(
            "{id} {n} samples, {:.6}% completeness",
            100. * n as f64 / 6000.
        );
        assert!(n as f64 / 6000. >= 0.9999);
        for p in 0..100 {
            assert_eq!(counts.get(&format!("p{d}_{p}")), Some(&30));
        }
    }
    assert_eq!(transitions, 30000);
    assert!(saves < transitions as u64 / 50);
    core.shutdown().await;
}
