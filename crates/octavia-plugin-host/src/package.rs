use crate::{event, Event, Severity};
use base64::{engine::general_purpose::STANDARD, Engine};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use octavia_config::PluginRef;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Result},
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub version: Version,
    pub kind: Kind,
    pub sdk: VersionReq,
    #[serde(flatten)]
    pub runtime: Runtime,
    pub platforms: Vec<String>,
    pub edition: Edition,
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "data_dirs"
    )]
    pub data_dirs: BTreeMap<String, PathBuf>,
}

fn data_dirs<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<BTreeMap<String, PathBuf>, D::Error> {
    let dirs = BTreeMap::<String, String>::deserialize(de)?;
    dirs.into_iter()
        .map(|(param, path)| {
            // Check both separator styles even when inspecting a package on Unix.
            if path.starts_with(['/', '\\'])
                || path.as_bytes().get(1) == Some(&b':')
                || path.split(['/', '\\']).any(|part| part == "..")
            {
                return Err(serde::de::Error::custom(format!(
                    "dataDirs.{param} must be a relative path without '..', got {path:?}"
                )));
            }
            Ok((param, PathBuf::from(path)))
        })
        .collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Driver,
    Processor,
    Storage,
    Sink,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    Community,
    Commercial,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(
    tag = "runtime",
    content = "entry",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum Runtime {
    Sidecar { exec: String },
    Wasm { module: String },
}

#[derive(Clone, Debug)]
pub struct InstalledPlugin {
    pub manifest: Manifest,
    pub entry: PathBuf,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Signed {
    key_id: String,
    signature: String,
}

fn invalid(reason: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}
/// Both key files contain two whitespace-separated fields: ID and base64
/// raw 32-byte Ed25519 key (private seed for signing, public for trust).
pub fn read_key(path: &Path) -> Result<(String, [u8; 32])> {
    if !path.symlink_metadata()?.is_file() {
        return Err(invalid("expected regular key file"));
    }
    let data = fs::read_to_string(path)?;
    let fields = data.split_whitespace().collect::<Vec<_>>();
    let [id, key] = fields.as_slice() else {
        return Err(invalid("expected key ID and base64 key"));
    };
    Ok((
        id.to_string(),
        STANDARD
            .decode(key)
            .map_err(invalid)?
            .try_into()
            .map_err(|_| invalid("expected 32 bytes"))?,
    ))
}

// TODO(official-key): add the release signing keys before distribution.
const OFFICIAL_KEYS: &[(&str, [u8; 32])] = &[];

fn payload(dir: &Path, manifest: &[u8]) -> Result<Vec<u8>> {
    let mut files = BTreeMap::new();
    for item in WalkDir::new(dir).follow_root_links(false) {
        let item = item?;
        if item.file_type().is_dir() {
            continue;
        }
        if !item.file_type().is_file() {
            return Err(invalid("links and special files are forbidden"));
        }
        let name = item
            .path()
            .strip_prefix(dir)
            .map_err(invalid)?
            .to_str()
            .ok_or_else(|| invalid("non UTF-8 path"))?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if name == "plugin.sig" {
            continue;
        }
        let mut hash = Sha256::new();
        if name == "plugin.json" {
            hash.update(manifest)
        } else {
            io::copy(&mut fs::File::open(item.path())?, &mut hash)?;
        }
        files.insert(name, format!("{:x}", hash.finalize()));
    }
    // BTreeMap and explicit field order keep canonical bytes independent of serde_json features.
    #[derive(Serialize)]
    struct Payload {
        files: BTreeMap<String, String>,
        manifest: String,
    }
    Ok(serde_json::to_vec(&Payload {
        files,
        manifest: format!("{:x}", Sha256::digest(manifest)),
    })?)
}

pub fn sign_plugin_dir(dir: impl AsRef<Path>, key_id: &str, key: &SigningKey) -> Result<()> {
    let dir = dir.as_ref();
    let bytes = payload(dir, &fs::read(dir.join("plugin.json"))?)?;
    fs::write(
        dir.join("plugin.sig"),
        serde_json::to_vec(&Signed {
            key_id: key_id.into(),
            signature: STANDARD.encode(key.sign(&bytes).to_bytes()),
        })?,
    )
}

pub fn platform() -> String {
    let os = if cfg!(windows) {
        "win"
    } else {
        std::env::consts::OS
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        a => a,
    };
    format!("{os}-{arch}")
}
pub(crate) fn simple(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':', '\0'])
}

#[derive(Default)]
pub struct PluginCatalog {
    pub plugins: Vec<InstalledPlugin>,
    pub events: Vec<Event>,
    dev_mode: bool,
    keys: BTreeMap<String, [u8; 32]>,
}
impl PluginCatalog {
    pub fn scan(dir: impl AsRef<Path>) -> Self {
        Self::scan_with_dev_mode(dir, false)
    }
    pub fn scan_with_dev_mode(dir: impl AsRef<Path>, dev_mode: bool) -> Self {
        Self::scan_with_trust_dirs(dir, dev_mode, &[])
    }
    /// Scan a plugin directory and additionally load trust anchors from the supplied
    /// installation directories. This keeps packaged trust separate from data-dir trust.
    pub fn scan_with_trust_dirs(
        dir: impl AsRef<Path>,
        dev_mode: bool,
        extra_trust_dirs: &[PathBuf],
    ) -> Self {
        let dir = dir.as_ref();
        let mut catalog = Self {
            dev_mode,
            ..Self::default()
        };
        if dev_mode {
            tracing::warn!("dev_mode enabled: plugin signature verification disabled")
        } else {
            let mut trust_dirs = vec![dir.parent().unwrap_or(Path::new(".")).join("trust")];
            trust_dirs.extend(extra_trust_dirs.iter().cloned());
            trust_dirs.sort();
            trust_dirs.dedup();
            for trust in trust_dirs {
                if !trust.exists() {
                    continue;
                }
                for file in WalkDir::new(&trust).max_depth(1).min_depth(1) {
                    match file {
                        Ok(f) if f.path().extension().is_some_and(|e| e == "pub") => {
                            match read_key(f.path()) {
                                Ok((id, key)) => {
                                    catalog.keys.insert(id, key);
                                }
                                Err(e) => catalog.reject(f.path(), e),
                            }
                        }
                        Err(e) => catalog.reject(&trust, e),
                        _ => (),
                    }
                }
            }
            for (id, key) in OFFICIAL_KEYS {
                catalog.keys.insert(id.to_string(), *key);
            }
        }
        for item in WalkDir::new(dir).min_depth(1).max_depth(2) {
            match item {
                Ok(f) if f.depth() == 1 && f.file_type().is_dir() => continue,
                Ok(f) => match catalog.inspect(f.path()) {
                    Ok(p) => catalog.plugins.push(p),
                    Err(e) => catalog.reject(f.path(), e),
                },
                Err(e) => catalog.reject(dir, e),
            }
        }
        catalog
    }
    fn reject(&mut self, path: &Path, reason: impl ToString) {
        self.events.push(event(
            path.display().to_string(),
            Severity::Warning,
            serde_json::json!({"reason":reason.to_string()}),
        ))
    }
    pub fn inspect(&self, dir: &Path) -> Result<InstalledPlugin> {
        if !dir.symlink_metadata()?.is_dir() {
            return Err(invalid("expected version directory"));
        }
        let path = dir.join("plugin.json");
        if !path.symlink_metadata()?.is_file() {
            return Err(invalid("expected regular manifest file"));
        }
        let raw = fs::read(path)?;
        let manifest: Manifest = serde_json::from_slice(&raw)?;
        if dir.file_name() != Some(manifest.version.to_string().as_ref())
            || dir.parent().and_then(Path::file_name) != Some(manifest.id.as_ref())
        {
            return Err(invalid("manifest does not match directory"));
        }
        if !manifest
            .sdk
            .matches(&Version::parse(env!("CARGO_PKG_VERSION")).map_err(invalid)?)
        {
            return Err(invalid("incompatible SDK"));
        }
        if !manifest.platforms.contains(&platform()) {
            return Err(invalid("unsupported platform"));
        }
        let file = match &manifest.runtime {
            Runtime::Sidecar { exec }
                if simple(exec) && !exec.to_ascii_lowercase().ends_with(".exe") =>
            {
                format!("{exec}{}", std::env::consts::EXE_SUFFIX)
            }
            Runtime::Wasm { module } if simple(module) && module.ends_with(".wasm") => {
                module.clone()
            }
            _ => return Err(invalid("invalid entry")),
        };
        let entry = dir.join(file);
        if !entry.symlink_metadata()?.is_file() {
            return Err(invalid("invalid entry file"));
        }
        if !self.dev_mode {
            let bytes = payload(dir, &raw)?;
            let signed: Signed = serde_json::from_slice(&fs::read(dir.join("plugin.sig"))?)?;
            let key = VerifyingKey::from_bytes(
                self.keys
                    .get(&signed.key_id)
                    .ok_or_else(|| invalid("untrusted key"))?,
            )
            .map_err(invalid)?;
            let sig = Signature::from_slice(&STANDARD.decode(signed.signature).map_err(invalid)?)
                .map_err(invalid)?;
            key.verify_strict(&bytes, &sig).map_err(invalid)?;
        }
        Ok(InstalledPlugin { manifest, entry })
    }
    pub fn dev_mode(&self) -> bool {
        self.dev_mode
    }
    pub fn resolve_ref(&self, r: &PluginRef) -> Option<&InstalledPlugin> {
        self.resolve(&r.id, &r.req)
    }
    pub fn resolve(&self, id: &str, req: &VersionReq) -> Option<&InstalledPlugin> {
        self.plugins
            .iter()
            .filter(|p| p.manifest.id == id && req.matches(&p.manifest.version))
            .max_by_key(|p| &p.manifest.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_manifest_round_trip() {
        let value = serde_json::json!({
            "id":"example.processor","version":"1.0.0","kind":"processor",
            "sdk":"*","runtime":"wasm","entry":{"module":"scale.wasm"},
            "platforms":[platform()],"edition":"commercial","description":"scale"
        });
        let manifest: Manifest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(manifest).unwrap(), value);
    }

    #[test]
    fn manifest_data_dirs() {
        let mut value = serde_json::json!({
            "id":"example.driver","version":"1.0.0","kind":"driver",
            "sdk":"*","runtime":"sidecar","entry":{"exec":"example"},
            "platforms":[platform()],"edition":"community","dataDirs":{"cache":"cache/files"}
        });
        let manifest: Manifest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(manifest.data_dirs["cache"], Path::new("cache/files"));
        for path in ["/tmp", r"C:\tmp", r"\\server\share", "a/../b", r"..\b"] {
            value["dataDirs"]["cache"] = path.into();
            let err = serde_json::from_value::<Manifest>(value.clone()).unwrap_err();
            assert!(err.to_string().contains("dataDirs.cache"), "{err}");
        }
    }

    #[test]
    fn entry_names_cannot_escape_package() {
        for name in ["", ".", "..", "../file", r"..\file", "C:driver"] {
            assert!(!simple(name));
        }
    }
}
