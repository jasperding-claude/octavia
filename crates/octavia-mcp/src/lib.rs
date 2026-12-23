//! Streamable HTTP API. Live URIs accept ?minIntervalMs=250. Changes are
//! carried in notifications/resources/updated params._meta.points.
//! Simulator faults use the simulator's reserved _fault string Write RPC.
pub mod auth;
mod server;
mod tools;
use anyhow::{anyhow, bail, ensure, Context, Result};
use auth::{Auth, Token};
use octavia_config::{self as cfg, CommitInfo, ConfigDocument, ConfigStore};
use octavia_core::Core;
use octavia_plugin_host::PluginCatalog;
use octavia_sdk::{proto::driver::PointRef, Event, EventKind, Sample, Severity, Value as Data};
use rmcp::model::*;
use serde_json::{json, Value};
pub use server::router;
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::Mutex, task::spawn_blocking};
fn now() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_millis() as i64
}
struct Node {
    core: Core,
    doc: ConfigDocument,
    dir: PathBuf,
    start: Instant,
    system: Arc<std::sync::Mutex<sysinfo::System>>,
}
#[derive(Clone)]
pub struct Engine {
    node: Arc<Mutex<Option<Node>>>,
    auth: Auth,
    tools: Arc<Vec<tools::Spec>>,
}
impl Engine {
    pub async fn start(dir: PathBuf, plugins: Vec<PathBuf>, dev: bool) -> Result<Self> {
        Self::start_with_install_root(dir, plugins, dev, None).await
    }
    pub async fn start_with_install_root(
        dir: PathBuf,
        plugins: Vec<PathBuf>,
        dev: bool,
        install_root: Option<PathBuf>,
    ) -> Result<Self> {
        let auth = Auth::open(dir.clone()).await?;
        let path = dir.join("config");
        let data_trust = dir.join("trust");
        let (doc, catalog) = spawn_blocking(move || -> Result<_> {
            let mut dirs = plugins.into_iter();
            let first = dirs.next().context("missing plugins directory")?;
            let mut extra_trust = vec![data_trust];
            if let Some(root) = install_root.as_ref() {
                extra_trust.push(root.join("trust"));
            }
            let mut catalog = PluginCatalog::scan_with_trust_dirs(&first, dev, &extra_trust);
            for p in dirs {
                catalog
                    .plugins
                    .extend(PluginCatalog::scan_with_trust_dirs(p, dev, &extra_trust).plugins);
            }
            let mut store = ConfigStore::open(&path)?;
            if store.current()?.is_none() {
                let default_path = install_root
                    .as_ref()
                    .map(|root| root.join("config/default.yaml"));
                let (doc, source) = match default_path.filter(|path| path.is_file()) {
                    Some(path) => (
                        serde_norway::from_slice::<cfg::ConfigDocument>(&std::fs::read(&path)?)?,
                        path.display().to_string(),
                    ),
                    None => (
                        serde_json::from_value::<cfg::ConfigDocument>(json!({
                            "version": 1,
                            "node": {"id": "octavia"},
                            "channels": []
                        }))?,
                        "built-in empty configuration".to_owned(),
                    ),
                };
                store.commit(
                    doc,
                    None,
                    CommitInfo {
                        author: "system".into(),
                        message: format!("default configuration from {source}"),
                    },
                )?;
                tracing::info!(source = %source, "applied default configuration version 1");
            }
            Ok((store.current()?.context("missing config")?.doc, catalog))
        })
        .await??;
        let core = Core::start(
            doc.clone(),
            catalog,
            dir.clone(),
            tokio::sync::mpsc::channel(1).0,
            Default::default(),
        )
        .await?;
        Ok(Self {
            node: Arc::new(Mutex::new(Some(Node {
                core,
                doc,
                dir,
                start: Instant::now(),
                system: Default::default(),
            }))),
            auth,
            tools: Arc::new(tools::specs(dev)),
        })
    }
    pub async fn shutdown(&self) {
        if let Some(n) = self.node.lock().await.take() {
            n.core.shutdown().await
        }
    }
    pub async fn core_liveness(&self, stale_after: Duration) -> bool {
        self.node
            .lock()
            .await
            .as_ref()
            .is_some_and(|node| node.core.liveness(stale_after))
    }
    #[doc(hidden)]
    pub async fn stall_scans_for_test(&self) {
        if let Some(node) = self.node.lock().await.as_ref() {
            node.core.stall_scans_for_test();
        }
    }
    // Only undo the version under observation. A later operator change wins.
    fn monitor_apply(&self, previous: u64, version: u64) {
        let weak = Arc::downgrade(&self.node);
        tokio::spawn(async move {
            for second in 1..=30 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(node) = weak.upgrade() else { return };
                let mut lock = node.lock().await;
                let Some(n) = lock.as_mut() else { return };
                if n.doc.version != version {
                    return;
                }
                let failed = n
                    .core
                    .supervisors()
                    .any(|(_, h)| *h.state().borrow() == octavia_plugin_host::State::Failed);
                let devices = n.core.stats().devices;
                let offline = second == 30
                    && !devices.is_empty()
                    && devices.values().all(|d| {
                        matches!(
                            d.state,
                            octavia_core::State::Backoff | octavia_core::State::Disconnected
                        )
                    });
                if failed || offline {
                    if n.config("system", "config.rollback", &json!({"version":previous}))
                        .await
                        .is_err()
                    {
                        n.event(
                            EventKind::ConfigChange,
                            "system",
                            json!({"rollbackFailed":previous}),
                        );
                    }
                    return;
                }
            }
        });
    }
    async fn invoke(&self, user: Token, name: String, args: Value) -> Result<Value> {
        let spec = self
            .tools
            .iter()
            .find(|s| s.tool.name == name)
            .context("unknown tool")?;
        let mut lock = self.node.lock().await;
        let node = lock.as_mut().context("shutting down")?;
        let previous = node.doc.version;
        let result = async {
            ensure!(
                user.role >= spec.role,
                "insufficient role: requires {:?}",
                spec.role
            );
            (spec.check)(args.clone())?;
            node.call(&self.auth, &user.name, &name, &args).await
        }
        .await;
        if result.is_ok() && name == "config.apply" && previous != node.doc.version {
            self.monitor_apply(previous, node.doc.version);
        }
        if !spec.read {
            let summary = audit_args(&name, args)?;
            // Validation and driver errors can echo user input. Keep raw errors
            // in the caller's response only.
            let message = if result.is_ok() {
                "completed"
            } else if user.role < spec.role {
                "insufficient role"
            } else if result.as_ref().is_err_and(|e| e.is::<serde_json::Error>()) {
                "invalid arguments"
            } else {
                "operation failed"
            };
            node.event(
                EventKind::Audit,
                &user.name,
                json!({
                    "tool":name,"args":summary,
                    "result":if result.is_ok(){"ok"}else{"error"},
                    "message":message
                }),
            );
        }
        result
    }
}
fn audit_args(tool: &str, mut args: Value) -> Result<Value> {
    if let Value::Object(fields) = &mut args {
        for (key, value) in fields {
            summarize_field(key, value, tool == "config.apply" && key == "doc")?;
        }
    } else {
        summarize_field("", &mut args, false)?;
    }
    Ok(args)
}

fn summarize_field(key: &str, value: &mut Value, force_hash: bool) -> Result<()> {
    let lower = key.to_ascii_lowercase();
    if ["token", "secret", "password", "key", "credential"]
        .iter()
        .any(|word| lower.contains(word))
    {
        *value = json!("<redacted>");
        return Ok(());
    }
    let long_string = value.as_str().is_some_and(|s| s.chars().count() > 256);
    if force_hash || long_string || value.is_object() || value.is_array() {
        let bytes = serde_json::to_vec(value)?;
        if force_hash || long_string || bytes.len() > 1024 {
            *value = json!({"size":bytes.len(),"sha256":auth::digest(&bytes)});
            return Ok(());
        }
    }
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                summarize_field(key, child, false)?;
            }
        }
        Value::Array(items) => {
            for item in items {
                summarize_field("", item, false)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[test]
fn ac_m7_05_audit_limits_and_redaction() -> Result<()> {
    let short = "界".repeat(256);
    let long = json!("界".repeat(257));
    let mut exact = json!(vec![0; 511]);
    exact[0] = json!(10);
    assert_eq!(exact.to_string().len(), 1024);
    let over = json!(vec![0; 512]);
    let args = json!({"short":short,"long":long,"points":[1,true,null,"a"],
        "exact":exact,"over":over,"nested":[{"apiKEY":"x","Password":"x",
        "clientSecret":"x","credentials":"x"}],"TOKEN":"x"});
    let summary = audit_args("test", args.clone())?;
    for key in ["short", "exact", "points"] {
        assert_eq!(summary[key], args[key]);
    }
    for key in ["long", "over"] {
        let bytes = serde_json::to_vec(&args[key])?;
        assert_eq!(
            summary[key],
            json!({"size":bytes.len(),"sha256":auth::digest(&bytes)})
        );
    }
    assert_eq!(summary["TOKEN"], "<redacted>");
    for key in ["apiKEY", "Password", "clientSecret", "credentials"] {
        assert_eq!(summary["nested"][0][key], "<redacted>");
    }
    Ok(())
}

fn sample(s: Sample) -> Value {
    let value = match s.value {
        Data::F64(x) => json!(x),
        Data::I64(x) => json!(x),
        Data::Bool(x) => json!(x),
        Data::Str(x) => json!(x),
    };
    json!({"value":value,"quality":s.quality.bits(),"ts":s.source_ts,"serverTs":s.server_ts})
}
fn event(e: Event) -> Value {
    json!({"id":e.id.to_string(),"ts":e.ts,"kind":format!("{:?}",e.kind),"source":e.source,"severity":format!("{:?}",e.severity),"payload":e.payload})
}
impl Node {
    fn event(&self, kind: EventKind, user: &str, payload: Value) {
        self.core.emit(Event {
            id: uuid::Uuid::new_v4(),
            ts: now(),
            kind,
            source: user.into(),
            severity: Severity::Info,
            payload,
        })
    }
    fn devices(&self) -> impl Iterator<Item = &cfg::Device> {
        self.doc.channels.iter().flat_map(|c| &c.devices)
    }
    fn latest(&self, id: &str) -> Result<Value> {
        let h = self.core.handle(id).context("unknown point")?;
        Ok(self.core.latest(h).map(sample).unwrap_or_default())
    }
    fn plugins(&self) -> Value {
        let processes=self.core.supervisors().map(|(id,h)|{
            let metrics=h.metrics().iter().map(|m|json!({
                "rss":m.rss_bytes,"cpu":m.cpu_percent,"restarts":m.restarts
            })).collect::<Vec<_>>();
            json!({"instance":id,"state":format!("{:?}",*h.state().borrow()),"pid":h.pid(),"metrics":metrics})
        }).collect::<Vec<_>>();
        let installed = self
            .core
            .catalog()
            .plugins
            .iter()
            .map(|p| {
                json!({
                    "id":p.manifest.id,"version":p.manifest.version.to_string()
                })
            })
            .collect::<Vec<_>>();
        json!({"installed":installed,"processes":processes})
    }
    async fn health(&self) -> Result<Value> {
        let system = self.system.clone();
        let path = self.dir.clone();
        let engine = spawn_blocking(move || -> Result<_> {
            let mut sys = system.lock().map_err(|_| anyhow!("metrics unavailable"))?;
            let pid = sysinfo::get_current_pid().map_err(|e| anyhow!(e))?;
            sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
            let p = sys.process(pid).context("engine process")?;
            Ok(json!({"rss":p.memory(),"cpu":p.cpu_usage(),"diskFree":fs2::available_space(path)?}))
        })
        .await??;
        Ok(
            json!({"engine":engine,"stats":self.core.stats(),"sidecars":self.plugins()["processes"],"eventLagged":self.core.event_lagged()}),
        )
    }
    async fn store<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut ConfigStore) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let path = self.dir.join("config");
        spawn_blocking(move || f(&mut ConfigStore::open(&path)?)).await?
    }
    async fn config(&mut self, user: &str, name: &str, a: &Value) -> Result<Value> {
        let num = |k: &str| a[k].as_u64().context("version required");
        let base = self.doc.version;
        let mut next = match name {
            "config.get" => return Ok(json!({"doc":self.doc,"version":base})),
            "config.history" => return self.store(|s| Ok(json!(s.history()?))).await,
            "config.diff" => {
                let (x, y) = (num("from")?, num("to")?);
                return self
                    .store(move |s| Ok(json!(cfg::diff(&s.get(x)?.doc, &s.get(y)?.doc))))
                    .await;
            }
            "config.rollback" => {
                let v = num("version")?;
                self.store(move |s| Ok(s.get(v)?.doc)).await?
            }
            _ => {
                let catalog = self.core.catalog();
                let doc = a["doc"].clone();
                let parsed = spawn_blocking(move || {
                    let mut schemas = cfg::StaticCatalog::default();
                    for p in &catalog.plugins {
                        schemas
                            .schemas
                            .entry(p.manifest.id.clone())
                            .or_default()
                            .insert(p.manifest.version.clone(), json!({}));
                    }
                    cfg::parse_value(doc, &schemas).map_err(|errors| {
                        anyhow!(
                            "{}",
                            errors
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })
                })
                .await??;
                if name == "config.validate" {
                    return Ok(json!({"valid":true}));
                }
                ensure!(
                    num("baseVersion")? == base,
                    "baseVersion conflict, current {base}"
                );
                parsed
            }
        };
        let plan = cfg::plan(&self.doc, &next);
        if a["dryRun"] == true {
            return Ok(json!(plan));
        }
        let restore = cfg::plan(&next, &self.doc);
        let copy = next.clone();
        let info = CommitInfo {
            author: user.into(),
            message: name.into(),
        };
        let applied = async {
            self.core.apply(next.clone(), plan).await?;
            self.store(move |s| Ok(s.commit(copy, Some(base), info)?))
                .await
        }
        .await;
        match applied {
            Ok(version) => {
                next.version = version;
                self.doc = next;
                self.event(EventKind::ConfigChange, user, json!({"version":version}));
                Ok(json!({"version":version}))
            }
            Err(e) => {
                self.core.apply(self.doc.clone(), restore).await?;
                Err(e)
            }
        }
    }
    async fn call(&mut self, auth: &Auth, user: &str, name: &str, a: &Value) -> Result<Value> {
        let str_arg = |key: &str| a[key].as_str().context("string argument required");
        let id = a["id"].as_str().unwrap_or_default();
        let c = &self.core;
        match name {
            "node.health" => return self.health().await,
            "node.info" => {
                return Ok(
                    json!({"version":env!("CARGO_PKG_VERSION"),"node":self.doc.node.id,"uptime":self.start.elapsed().as_secs(),"dataDir":self.dir,"configVersion":self.doc.version}),
                )
            }
            n if n.starts_with("config.") => return self.config(user, name, a).await,
            "device.list" | "device.get" => {
                let stats = c.stats();
                let mut rows=self.devices().filter(|d|name=="device.list"||id==d.id).map(|d|json!({"id":d.id,"stats":stats.get(&d.id),"points":d.points,"write":d.write})).collect::<Vec<_>>();
                return if name == "device.list" {
                    Ok(json!(rows))
                } else {
                    rows.pop().context("unknown device")
                };
            }
            "point.list" => {
                let device = a["device"].as_str();
                ensure!(
                    device.is_none_or(|id| self.devices().any(|d| d.id == id)),
                    "unknown device"
                );
                return Ok(json!(self
                    .devices()
                    .filter(|d| device.is_none_or(|id| d.id == id))
                    .flat_map(|d| &d.points)
                    .collect::<Vec<_>>()));
            }
            "point.read" => {
                let ids: Vec<String> = serde_json::from_value(a["ids"].clone())?;
                ensure!(!ids.is_empty(), "ids required");
                let mut rows = JsonObject::new();
                for id in ids {
                    rows.insert(id.clone(), self.latest(&id)?);
                }
                return Ok(Value::Object(rows));
            }
            "point.write" => {
                let (d, p) = self
                    .devices()
                    .find_map(|d| d.points.iter().find(|p| p.id == id).map(|p| (d, p)))
                    .context("unknown point")?;
                ensure!(d.write && p.address != "_fault", "device write disabled");
                let v = &a["value"];
                let value = match p.data_type.as_str() {
                    "string" | "str" => Data::Str(str_arg("value")?.into()),
                    "bool" => Data::Bool(v.as_bool().context("expected boolean")?),
                    "int" | "i64" => Data::I64(v.as_i64().context("expected integer")?),
                    _ => Data::F64(v.as_f64().context("expected number")?),
                };
                c.write(
                    &d.id,
                    PointRef {
                        address: p.address.clone(),
                        handle: c.handle(id).context("unknown handle")?,
                        name: p.name.clone(),
                        data_type: p.data_type.clone(),
                        length: p.length,
                    },
                    value,
                )
                .await?
            }
            "simulator.inject_fault" => {
                let device = str_arg("device")?;
                let d = self
                    .doc
                    .channels
                    .iter()
                    .filter(|ch| ch.driver.id == "octavia.driver.simulator")
                    .flat_map(|ch| &ch.devices)
                    .find(|d| d.id == device)
                    .context("unknown simulator device")?;
                let mut fault = a.clone();
                if let Some(points) = fault.get_mut("points").and_then(Value::as_array_mut) {
                    for point in points {
                        if let Some(p) = d.points.iter().find(|p| point == &p.id) {
                            *point = json!(p.address)
                        }
                    }
                }
                c.write(
                    device,
                    PointRef {
                        address: "_fault".into(),
                        data_type: "string".into(),
                        ..Default::default()
                    },
                    Data::Str(fault.to_string()),
                )
                .await?
            }
            "events.query" | "history.query" => {
                let from = a["from"].as_i64().context("from required")?;
                let to = a["to"].as_i64().context("to required")?;
                ensure!(from < to, "invalid time range");
                if name == "events.query" {
                    let events = if self.doc.storage.is_empty() {
                        c.recent_events(None)
                    } else {
                        c.history_events(from, to).await?
                    };
                    let mut rows = events
                        .into_iter()
                        .filter(|e| {
                            (from..to).contains(&e.ts)
                                && a["kind"].as_str().is_none_or(|k| {
                                    k.eq_ignore_ascii_case(&format!("{:?}", e.kind))
                                })
                        })
                        .map(event)
                        .collect::<Vec<_>>();
                    if let Some(n) = a["limit"].as_u64() {
                        rows.drain(..rows.len().saturating_sub(n as usize));
                    }
                    return Ok(json!(rows));
                }
                let points: Vec<String> = serde_json::from_value(a["points"].clone())?;
                ensure!(
                    !points.is_empty() && a["buckets"] != 0,
                    "invalid points or buckets"
                );
                let mut rows = vec![];
                for row in c
                    .history(
                        points,
                        from,
                        to,
                        serde_json::from_value(a["buckets"].clone())?,
                    )
                    .await?
                {
                    let s = sample(row.last.context("missing last sample")?.try_into()?);
                    rows.push(json!({"point":row.point_id,"ts":s["ts"],"value":s["value"],"quality":s["quality"],"bucket":row.bucket_start_ms,"min":row.min,"max":row.max,"avg":row.avg}));
                }
                return Ok(json!(rows));
            }
            "alarm.list" => return Ok(json!(c.alarms())),
            "alarm.ack" => c.ack(id, user).await?,
            "alarm.unshelve" => c.unshelve(id, user).await?,
            "alarm.shelve" => {
                let until = match (a["until"].as_i64(), a["for"].as_str()) {
                    (Some(t), None) => t,
                    (None, Some(s)) => now()
                        .checked_add(humantime::parse_duration(s)?.as_millis().try_into()?)
                        .context("duration overflow")?,
                    _ => bail!("provide until or for"),
                };
                c.shelve(id, until, user).await?
            }
            "plugin.list" => return Ok(self.plugins()),
            "plugin.restart" | "sidecar.kill" => {
                let instance = str_arg("instance")?;
                let (_, host) = c
                    .supervisors()
                    .find(|(key, _)| *key == instance)
                    .context("unknown instance")?;
                if name == "plugin.restart" {
                    host.restart()?
                } else {
                    let pid = sysinfo::Pid::from_u32(host.pid().context("not running")?);
                    spawn_blocking(move || {
                        let mut s = sysinfo::System::new();
                        s.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                        ensure!(s.process(pid).is_some_and(|p| p.kill()), "kill failed");
                        Ok::<_, anyhow::Error>(())
                    })
                    .await??;
                }
            }
            "processor.reload" => {
                c.pipeline
                    .reload_operator(id, str_arg("path")?.into())
                    .await?
            }
            "token.list" => {
                return Ok(json!(auth
                .list()
                .await
                .iter()
                .map(
                    |t| json!({"name":t.name,"role":t.role,"created":t.created,"revoked":t.revoked})
                )
                .collect::<Vec<_>>()))
            }
            "token.create" => {
                return Ok(
                    json!({"token":auth.change(str_arg("name")?.into(),Some(serde_json::from_value(a["role"].clone())?)).await?}),
                )
            }
            "token.revoke" => {
                auth.change(str_arg("name")?.into(), None).await?;
            }
            _ => bail!("unknown tool"),
        }
        Ok(json!({"ok":true}))
    }
}
