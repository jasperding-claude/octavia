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
pub fn systemd_service_unit(install_dir: &Path) -> Result<String, String> {
    if !install_dir.is_absolute() {
        return Err("install directory must be absolute".into());
    }
    let executable = install_dir.join("octavia-engine");
    Ok(format!(
        "[Unit]\nDescription=Octavia Engine\nAfter=network-online.target\nWants=network-online.target\n[Service]\nType=notify\nWatchdogSec=30\nRestart=always\nRestartSec=2\nUser=octavia\nExecStart={} run --data-dir /var/lib/octavia\nNoNewPrivileges=true\nProtectSystem=strict\nReadWritePaths=/var/lib/octavia\nPrivateTmp=true\n[Install]\nWantedBy=multi-user.target\n",
        executable.display()
    ))
}
pub mod mqtt;
