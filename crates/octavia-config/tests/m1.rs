#![allow(clippy::unwrap_used)]
use octavia_config::*;
use semver::Version;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
const YAML: &str = include_str!("fixtures/architecture-6.2.yaml");
fn catalog() -> StaticCatalog {
    let mut c = StaticCatalog::default();
    for (id, major) in [
        ("octavia.driver.modbus", 2),
        ("octavia.sink.mqtt", 1),
        ("octavia.storage.sqlite", 1),
        ("scale", 1),
        ("alarm", 1),
    ] {
        c.schemas
            .entry(id.into())
            .or_default()
            .insert(Version::new(major, 0, 0), json!({}));
    }
    c
}
// Section 6.2 references a template whose body is omitted from the example.
fn yaml() -> String {
    format!("{YAML}pipelineTemplates: {{ pressure-clean: [] }}\n")
}
fn raw() -> Value {
    serde_norway::from_str(&yaml()).unwrap()
}
fn doc() -> ConfigDocument {
    parse_yaml(&yaml(), &catalog()).unwrap()
}
#[test]
fn ac_m1_01_architecture() {
    let d = doc();
    assert_eq!(d, parse_json(&raw().to_string(), &catalog()).unwrap());
    assert_eq!(d, parse_value(json!(d), &catalog()).unwrap());
    assert_eq!(d.channels[0].devices[0].extra["unitId"], 1);
    assert_eq!(
        d.storage[0].retention,
        Some(Period(Duration::from_secs(604800)))
    );
}
fn paths(v: Value, c: &StaticCatalog, expected: &[&str]) {
    let errors = parse_value(v, c).unwrap_err();
    for path in expected {
        assert!(
            errors.iter().any(|e| e.path == *path),
            "{path} missing in {errors:?}"
        )
    }
}
#[test]
fn ac_m1_02_structure() {
    let mut v = raw();
    v["version"] = json!("bad");
    v["channels"][0]["devices"][0]["points"][0]["scan"] = json!(2);
    paths(
        v,
        &catalog(),
        &["/version", "/channels/0/devices/0/points/0/scan"],
    )
}
#[test]
fn ac_m1_02_plugin_params() {
    let mut c = catalog();
    for (id, key) in [
        ("scale", "k"),
        ("octavia.driver.modbus", "port"),
        ("octavia.sink.mqtt", "broker"),
        ("octavia.storage.sqlite", "path"),
    ] {
        let schema = c.schemas.get_mut(id).unwrap().values_mut().next().unwrap();
        *schema = json!({"required":[key],"properties":{(key):{"type":"boolean"}}});
    }
    paths(
        raw(),
        &c,
        &[
            "/channels/0/devices/0/points/0/pipeline/0/k",
            "/channels/0/params/port",
            "/sinks/0/params/broker",
            "/storage/0/params/path",
        ],
    )
}
#[test]
fn ac_m1_02_missing_plugin() {
    paths(
        raw(),
        &StaticCatalog::default(),
        &[
            "/channels/0/driver",
            "/storage/0/plugin",
            "/sinks/0/plugin",
            "/channels/0/devices/0/points/0/pipeline/0/use",
        ],
    )
}
#[test]
fn ac_m1_02_missing_scan_and_address() {
    let mut c = catalog();
    c.address_check = Some(|_, _, _| Err("bad address".into()));
    let mut v = raw();
    v["channels"][0]["devices"][0]["scanGroups"] = json!({});
    paths(
        v,
        &c,
        &[
            "/channels/0/devices/0/points/0/scan",
            "/channels/0/devices/0/points/0/address",
        ],
    )
}
#[test]
fn ac_m1_02_missing_template() {
    paths(
        serde_norway::from_str(YAML).unwrap(),
        &catalog(),
        &["/channels/0/devices/0/points/0/pipeline/1/use"],
    )
}
#[test]
fn ac_m1_02_duplicate() {
    let mut v = raw();
    let duplicate = v["channels"][0].clone();
    v["channels"].as_array_mut().unwrap().push(duplicate);
    paths(
        v,
        &catalog(),
        &[
            "/channels/1/id",
            "/channels/1/devices/0/id",
            "/channels/1/devices/0/points/0/id",
        ],
    )
}
#[test]
fn ac_m1_02_serial() {
    for (a, b) in [
        ("COM3", "com3"),
        ("/dev/ttyUSB0", "/dev/ttyUSB0"),
        ("custom", "custom"),
    ] {
        let mut v = raw();
        v["channels"][0]["params"] = json!({"mode":"rtu","port":a});
        v["channels"].as_array_mut().unwrap().push(json!({"id":"other","driver":"octavia.driver.modbus","params":{"mode":"rtu","port":b},"devices":[]}));
        paths(v, &catalog(), &["/channels/1/params/port"])
    }
}
#[test]
fn ac_m1_03_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = ConfigStore::open(dir.path()).unwrap();
    assert!(s.current().unwrap().is_none());
    let mut d = doc();
    let info = CommitInfo {
        author: "test".into(),
        message: "first".into(),
    };
    s.commit(d.clone(), None, info.clone()).unwrap();
    d.node.name = Some("new".into());
    s.commit(d, Some(1), Default::default()).unwrap();
    assert_eq!(s.rollback(1, Default::default()).unwrap(), 3);
    let mut first = s.get(1).unwrap();
    assert_eq!(first.meta.info, info);
    first.doc.version = 3;
    let current = s.current().unwrap().unwrap();
    assert_eq!(current.doc, first.doc);
    assert_eq!(current.meta.base_version, Some(2));
}
#[test]
fn ac_m1_04_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = ConfigStore::open(dir.path()).unwrap();
    let mut other = ConfigStore::open(dir.path()).unwrap();
    s.commit(doc(), None, Default::default()).unwrap();
    assert!(matches!(
        other.commit(doc(), None, Default::default()),
        Err(StoreError::Conflict { .. })
    ));
    assert!(!dir.path().join("v000002.yaml").exists());
    assert_eq!(s.history().unwrap().len(), 1)
}
#[test]
fn ac_m1_07_generate() {
    let mut v = raw();
    let mut explicit = v.clone();
    v["channels"][0]["devices"][0]["points"] = json!([{"generate":{"count":10000,"start":1,"step":2,"idPrefix":"p","namePrefix":"Point","addressStart":40001,"type":"float32","scan":"fast"}}]);
    let c = catalog();
    let start = Instant::now();
    let actual = parse_value(v, &c).unwrap();
    let elapsed = start.elapsed();
    eprintln!("10k expansion and validation {elapsed:?}");
    assert!(elapsed < Duration::from_secs(1));
    explicit["channels"][0]["devices"][0]["points"]=Value::Array((1..20001).step_by(2).map(|n|json!({"id":format!("p{n}"),"name":format!("Point{n}"),"address":(40000+n).to_string(),"type":"float32","scan":"fast"})).collect());
    assert_eq!(
        actual,
        serde_json::from_value::<ConfigDocument>(explicit).unwrap()
    )
}
#[test]
fn ac_m1_08_retention() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = ConfigStore::open(dir.path()).unwrap();
    let d = doc();
    let mut base = None;
    for i in 1..=202 {
        let n = s.commit(d.clone(), base, Default::default()).unwrap();
        assert_eq!(n, i);
        base = Some(n)
    }
    assert_eq!(s.history().unwrap().len(), 200);
    assert_eq!(s.current().unwrap().unwrap().doc.version, 202);
    for ext in ["yaml", "meta.json"] {
        assert!(!dir.path().join(format!("v000002.{ext}")).exists())
    }
    let mut s = s.with_retention(1);
    assert_eq!(s.rollback(3, Default::default()).unwrap(), 203);
    assert_eq!(s.history().unwrap().len(), 1);
    assert_eq!(s.current().unwrap().unwrap().meta.version, 203);
}
#[test]
fn ac_m1_05_scopes() {
    use Action::*;
    let old = doc();
    let device = String::from("press-01");
    let update = UpdatePoints {
        device: device.clone(),
    };
    let rebuild = RebuildScan {
        device: device.clone(),
    };
    let restart = RestartChannel {
        channel: "plc-bus".into(),
    };
    let check = |new: &ConfigDocument, expected: Vec<Action>| {
        assert_eq!(plan(&old, new).actions, expected.into_iter().collect());
        assert!(!diff(&old, new).to_string().is_empty());
    };
    assert_eq!(plan(&old, &old), ChangePlan::default());
    let mut new = old.clone();
    new.channels[0].devices[0].points.clear();
    check(&new, vec![update.clone()]);
    assert_eq!(plan(&new, &old).actions, [update.clone()].into());
    assert_eq!(diff(&new, &old).changes[0].kind, Kind::Added);
    assert_eq!(diff(&old, &new).changes[0].kind, Kind::Removed);
    for field in ["name", "address", "type", "scan"] {
        let mut new = old.clone();
        let p = &mut new.channels[0].devices[0].points[0];
        match field {
            "name" => p.name = "changed".into(),
            "address" => p.address = "40002".into(),
            "type" => p.data_type = "int16".into(),
            _ => p.scan = "slow".into(),
        }
        check(
            &new,
            vec![if field == "name" {
                update.clone()
            } else {
                rebuild.clone()
            }],
        );
    }
    let mut new = old.clone();
    let step = new.channels[0].devices[0].points[0].pipeline[0].clone();
    new.pipeline_templates
        .get_mut("pressure-clean")
        .unwrap()
        .push(step);
    check(&new, vec![update]);
    new.channels[0].devices[0]
        .scan_groups
        .insert("extra".into(), Period(Duration::from_secs(2)));
    check(&new, vec![rebuild]);
    new.channels[0].devices[0]
        .params
        .insert("id".into(), json!(1));
    check(&new, vec![ReconnectDevice { device }]);
    new.channels[0].params.clear();
    check(&new, vec![restart.clone()]);
    new.channels[0].driver = "octavia.driver.modbus@3.x".parse().unwrap();
    check(
        &new,
        vec![
            restart,
            StartPluginVersion {
                plugin: "octavia.driver.modbus@3.*".into(),
            },
        ],
    );
    let mut new = old.clone();
    new.storage[0].retention = None;
    new.sinks[0].params.clear();
    check(
        &new,
        vec![
            RestartStorage { id: "local".into() },
            RestartSink {
                id: "mqtt-main".into(),
            },
        ],
    );
    new.engine.insert("logLevel".into(), json!("debug"));
    assert!(plan(&old, &new).requires_engine_restart)
}

#[test]
fn ac_m1_02_multiple_formats() {
    let mut v = raw();
    v["channels"][0]["driver"] = json!("driver@invalid");
    v["storage"][0]["retention"] = json!("later");
    v["channels"][0]["devices"][0]["scanGroups"]["fast"] = json!("often");
    paths(
        v,
        &catalog(),
        &[
            "/channels/0/driver",
            "/storage/0/retention",
            "/channels/0/devices/0/scanGroups/fast",
        ],
    )
}
#[test]
fn storage_and_buffer_schema() {
    let mut v = raw();
    let p = "/channels/0/devices/0/points/0";
    for invalid in [
        json!({"mode":"on-change","deadband":-1}),
        json!({"mode":"sample"}),
        json!({"mode":"sample","period":"99ms"}),
        json!({"mode":"bogus"}),
    ] {
        v.pointer_mut(p).unwrap()["storage"] = invalid;
        assert!(parse_value(v.clone(), &catalog()).is_err());
    }
    let point = v.pointer_mut(p).unwrap();
    point["storage"] = json!({"mode":"sample","period":"100ms"});
    point["priority"] = json!("low");
    let d = parse_value(v.clone(), &catalog()).unwrap();
    assert_eq!(d.engine.buffer, Buffer::default());
    assert_eq!(d.channels[0].devices[0].points[0].priority, Priority::Low);
    v.pointer_mut(p).unwrap()["priority"] = json!(3);
    assert!(parse_value(v.clone(), &catalog()).is_err());
    v.pointer_mut(p)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("priority");
    v.pointer_mut(p)
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("storage");
    v["engine"] = json!({"buffer":{"capacityBytes":5,"segmentBytes":1,"spillAfter":"1s"}});
    let d = parse_value(v, &catalog()).unwrap();
    assert_eq!(d.engine.buffer.spill_after.0, Duration::from_secs(1));
    let point = &d.channels[0].devices[0].points[0];
    assert_eq!(
        (point.priority, point.storage),
        (Priority::Normal, StoragePolicy::All)
    );
}
