//! MCP server: the only management interface of the engine. Clients (Flutter app,
//! CLI, AI agents) call these tools over Streamable HTTP.

use std::sync::{atomic::Ordering, Arc};

use rmcp::{
    handler::server::wrapper::Parameters,
    schemars::{self, JsonSchema},
    tool, tool_router,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
};
use serde::Deserialize;
use serde_json::json;

use crate::Engine;

#[derive(Clone)]
pub struct Tools {
    engine: Arc<Engine>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReadLatestArgs {
    /// Device id, e.g. "press-01"
    pub device: String,
    /// Maximum number of points to return (default 10)
    pub limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
pub struct HistoryArgs {
    pub device: String,
    /// Index of the point within the device (0-based)
    pub point: u32,
    /// Look-back window in seconds (default 60)
    pub seconds: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ReloadArgs {
    /// Path of the new WebAssembly operator module
    pub path: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SidecarArgs {
    /// Sidecar id from the configuration, e.g. "modbus"
    pub id: String,
}

#[tool_router(server_handler)]
impl Tools {
    #[tool(description = "Engine health: uptime, memory and CPU of engine and sidecars, counters and latency percentiles since start", annotations(read_only_hint = true))]
    async fn node_health(&self) -> String {
        let e = &self.engine;
        let v = json!({
            "usage": crate::usage_json(e),
            "operator": *e.shared.operator_version.lock().unwrap(),
            "stats": e.stats.snapshot(false),
        });
        v.to_string()
    }

    #[tool(description = "List devices with online status, point count and last error", annotations(read_only_hint = true))]
    async fn list_devices(&self) -> String {
        let list: Vec<_> = self.engine.devices.iter().map(|d| d.status.lock().unwrap().clone()).collect();
        serde_json::to_string(&list).unwrap()
    }

    #[tool(description = "Read the latest processed values of a device", annotations(read_only_hint = true))]
    async fn read_latest(&self, Parameters(a): Parameters<ReadLatestArgs>) -> String {
        let Some(d) = self.engine.devices.iter().find(|d| d.cfg.id == a.device) else {
            return json!({"error": "unknown device"}).to_string();
        };
        let n = a.limit.unwrap_or(10).min(d.cfg.points.count);
        let latest = self.engine.shared.latest.read().unwrap();
        let values: Vec<_> = (0..n)
            .map(|i| {
                let l = latest[(d.base_handle + i) as usize];
                json!({"point": format!("{}_{:04}", d.cfg.points.prefix, i), "value": l.value, "ts_ms": l.ts_ms, "quality": l.quality})
            })
            .collect();
        json!({"device": a.device, "values": values}).to_string()
    }

    #[tool(description = "Query stored history of one point", annotations(read_only_hint = true))]
    async fn query_history(&self, Parameters(a): Parameters<HistoryArgs>) -> String {
        let Some(d) = self.engine.devices.iter().find(|d| d.cfg.id == a.device) else {
            return json!({"error": "unknown device"}).to_string();
        };
        let since = octavia_core::now_ms() - a.seconds.unwrap_or(60) * 1000;
        match octavia_core::storage::query(&self.engine.cfg.sqlite, d.base_handle + a.point, since, 1000) {
            Ok(rows) => {
                let rows: Vec<_> = rows.iter().map(|r| json!([r.ts_ms, r.value, r.quality])).collect();
                json!({"device": a.device, "point": a.point, "rows": rows.len(), "data": rows}).to_string()
            }
            Err(e) => json!({"error": e.to_string()}).to_string(),
        }
    }

    #[tool(description = "Hot-swap the WebAssembly processing operator without stopping collection")]
    async fn processor_reload(&self, Parameters(a): Parameters<ReloadArgs>) -> String {
        let shared = &self.engine.shared;
        shared.reload_result.lock().unwrap().clear();
        *shared.reload_request.lock().unwrap() = Some(a.path);
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let r = shared.reload_result.lock().unwrap().clone();
            if !r.is_empty() {
                return json!({"result": r}).to_string();
            }
        }
        json!({"result": "pending: applied before the next batch"}).to_string()
    }

    #[tool(description = "Test helper: kill a driver sidecar process to verify isolation and automatic restart", annotations(destructive_hint = true))]
    async fn sidecar_kill(&self, Parameters(a): Parameters<SidecarArgs>) -> String {
        let Some((_, pid)) = self.engine.sidecars.iter().find(|(id, _)| *id == a.id) else {
            return json!({"error": "unknown sidecar"}).to_string();
        };
        let pid = pid.load(Ordering::Relaxed);
        if pid == 0 {
            return json!({"error": "sidecar not running"}).to_string();
        }
        let rc = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        json!({"killed": pid, "rc": rc}).to_string()
    }
}

pub async fn serve(engine: Arc<Engine>) -> anyhow::Result<()> {
    let listen = engine.cfg.mcp_listen.clone();
    let tools = Tools { engine };
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default(),
    );
    let router = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    tracing::info!("MCP server on http://{listen}/mcp");
    axum::serve(listener, router).await?;
    Ok(())
}
