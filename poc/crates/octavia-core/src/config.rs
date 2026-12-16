use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub scan_ms: u64,
    pub sqlite: String,
    #[serde(default = "default_retention")]
    pub retention_s: i64,
    pub processor: ProcessorConfig,
    pub mcp_listen: String,
    pub stats_file: String,
    #[serde(default = "default_stats_every")]
    pub stats_every_s: u64,
    pub sidecars: Vec<SidecarConfig>,
    pub devices: Vec<DeviceConfig>,
}
fn default_retention() -> i64 { 600 }
fn default_stats_every() -> u64 { 10 }

#[derive(Debug, Clone, Deserialize)]
pub struct ProcessorConfig {
    pub wasm: String,
    pub scale: f64,
    pub offset: f64,
    pub deadband: f64,
    /// Fuel budget per batch; a runaway operator traps instead of hanging the engine.
    #[serde(default = "default_fuel")]
    pub fuel_per_batch: u64,
}
fn default_fuel() -> u64 { 50_000_000 }

#[derive(Debug, Clone, Deserialize)]
pub struct SidecarConfig {
    pub id: String,
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub endpoint: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceConfig {
    pub id: String,
    pub sidecar: String,
    pub params: serde_json::Value,
    pub points: PointSpec,
}

/// Points are generated from a compact spec so the PoC can scale to 10k points.
#[derive(Debug, Clone, Deserialize)]
pub struct PointSpec {
    pub count: u32,
    pub start: u32,
    pub step: u32,
    pub data_type: String,
    pub prefix: String,
}

impl Config {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }
}
