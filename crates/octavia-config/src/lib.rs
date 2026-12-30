//! Synchronous configuration service. Use parse_yaml / parse_json before committing.
mod changes;
mod model;
mod store;
mod validation;
pub use changes::*;
pub use model::*;
use std::path::Path;
pub use store::*;
pub use validation::*;

/// Render the Linux service unit used by both `octavia service install` and
/// release packages. Keeping this in the config crate avoids drift between
/// installation and packaged deployment.
/// systemd unit for the engine.
///
/// Watchdog budget (acceptance M10-03: a stalled engine is restarted within 30 s): the
/// engine stops notifying at most `WatchdogSec/4` (3.75 s) after a stall, systemd aborts
/// it `WatchdogSec` (15 s) later, waits at most `TimeoutAbortSec` (5 s) for the core dump
/// before killing it, and restarts after `RestartSec` (2 s): about 26 s in the worst case.
/// Without `TimeoutAbortSec` the core dump wait falls back to `TimeoutStopSec` (90 s); the
/// field test measured 15 s on Ubuntu 24.04.
pub fn systemd_service_unit(install_dir: &Path) -> Result<String, String> {
    if !install_dir.is_absolute() {
        return Err("install directory must be absolute".into());
    }
    let executable = install_dir.join("octavia-engine");
    Ok(format!(
        "[Unit]\nDescription=Octavia Engine\nAfter=network-online.target\nWants=network-online.target\n[Service]\nType=notify\nWatchdogSec=15\nTimeoutAbortSec=5\nRestart=always\nRestartSec=2\nUser=octavia\nExecStart={} run --data-dir /var/lib/octavia\nNoNewPrivileges=true\nProtectSystem=strict\nReadWritePaths=/var/lib/octavia\nPrivateTmp=true\n[Install]\nWantedBy=multi-user.target\n",
        executable.display()
    ))
}
pub mod mqtt;
