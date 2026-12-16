use crate::ConfigDocument;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("base {base:?} differs from current {current:?}")]
    Conflict {
        base: Option<u64>,
        current: Option<u64>,
    },
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Yaml(#[from] serde_norway::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid version number")]
    Version,
    #[error("version {0} unavailable")]
    Missing(u64),
}
type Result<T> = std::result::Result<T, StoreError>;
#[derive(Default, Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommitInfo {
    pub author: String,
    pub message: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VersionMeta {
    pub version: u64,
    pub time: SystemTime,
    #[serde(flatten)]
    pub info: CommitInfo,
    pub base_version: Option<u64>,
}
#[derive(Debug, PartialEq)]
pub struct Versioned {
    pub doc: ConfigDocument,
    pub meta: VersionMeta,
}
pub struct ConfigStore {
    dir: PathBuf,
    keep: usize,
    #[cfg(test)]
    fault: Option<(String, bool)>,
}
impl ConfigStore {
    /// Pass the config directory itself.
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.into(),
            keep: 200,
            #[cfg(test)]
            fault: None,
        })
    }
    pub fn with_retention(mut self, count: usize) -> Self {
        self.keep = count.max(1);
        self
    }
    fn lock(&self, write: bool) -> Result<File> {
        let f = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join(".lock"))?;
        if write {
            f.lock()?
        } else {
            f.lock_shared()?
        }
        Ok(f)
    }
    fn head(&self) -> Result<Option<u64>> {
        match fs::read_to_string(self.dir.join("current")) {
            Ok(s) => Ok(Some(s.trim().parse().map_err(|_| StoreError::Version)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn meta(&self, n: u64) -> Result<VersionMeta> {
        Ok(serde_json::from_slice(&fs::read(
            self.dir.join(format!("v{n:06}.meta.json")),
        )?)?)
    }
    fn load(&self, meta: VersionMeta) -> Result<Versioned> {
        let doc = serde_norway::from_slice(&fs::read(
            self.dir.join(format!("v{:06}.yaml", meta.version)),
        )?)?;
        Ok(Versioned { doc, meta })
    }
    pub fn current(&self) -> Result<Option<Versioned>> {
        let _guard = self.lock(false)?;
        self.head()?.map(|n| self.load(self.meta(n)?)).transpose()
    }
    pub fn get(&self, n: u64) -> Result<Versioned> {
        let _guard = self.lock(false)?;
        self.load(
            self.chain()?
                .into_iter()
                .find(|m| m.version == n)
                .ok_or(StoreError::Missing(n))?,
        )
    }
    pub fn history(&self) -> Result<Vec<VersionMeta>> {
        let _guard = self.lock(false)?;
        self.chain()
    }
    // Follow only published versions, stopping at the retention boundary.
    fn chain(&self) -> Result<Vec<VersionMeta>> {
        let mut next = self.head()?;
        let mut history = vec![];
        while let Some(n) = next {
            let m = match self.meta(n) {
                Err(StoreError::Io(e))
                    if !history.is_empty() && e.kind() == io::ErrorKind::NotFound =>
                {
                    break
                }
                other => other?,
            };
            if m.version != n || m.base_version.is_some_and(|b| b >= n) {
                return Err(StoreError::Version);
            }
            next = m.base_version;
            history.push(m)
        }
        Ok(history)
    }
    fn publish(&self, name: &str, data: &[u8]) -> Result<()> {
        let tmp = self.dir.join(".pending");
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        #[cfg(test)]
        self.inject(name, false)?;
        fs::rename(tmp, self.dir.join(name))?;
        #[cfg(test)]
        self.inject(name, true)?;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
    #[cfg(test)]
    fn inject(&self, name: &str, after: bool) -> Result<()> {
        if self.fault == Some((name.into(), after)) {
            return Err(io::Error::other("injected interruption").into());
        }
        Ok(())
    }
    /// Commit an already validated document. The store owns the version field.
    pub fn commit(
        &mut self,
        doc: ConfigDocument,
        base: Option<u64>,
        info: CommitInfo,
    ) -> Result<u64> {
        let _guard = self.lock(true)?;
        let current = self.head()?;
        if current != base {
            return Err(StoreError::Conflict { base, current });
        }
        self.write(doc, base, info)
    }
    pub fn rollback(&mut self, to: u64, info: CommitInfo) -> Result<u64> {
        let _guard = self.lock(true)?;
        let meta = self
            .chain()?
            .into_iter()
            .find(|m| m.version == to)
            .ok_or(StoreError::Missing(to))?;
        self.write(self.load(meta)?.doc, self.head()?, info)
    }
    fn write(
        &self,
        mut doc: ConfigDocument,
        base_version: Option<u64>,
        info: CommitInfo,
    ) -> Result<u64> {
        let mut versions = vec![];
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name();
            if let Some(n) = name
                .to_string_lossy()
                .strip_prefix('v')
                .and_then(|s| s.strip_suffix(".yaml"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                versions.push(n)
            }
        }
        let version = versions
            .iter()
            .copied()
            .chain(base_version)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(StoreError::Version)?;
        doc.version = version;
        let meta = VersionMeta {
            version,
            time: SystemTime::now(),
            info,
            base_version,
        };
        let retained: std::collections::HashSet<_> = self
            .chain()?
            .iter()
            .take(self.keep - 1)
            .map(|m| m.version)
            .collect();
        self.publish(
            &format!("v{version:06}.yaml"),
            serde_norway::to_string(&doc)?.as_bytes(),
        )?;
        self.publish(
            &format!("v{version:06}.meta.json"),
            &serde_json::to_vec(&meta)?,
        )?;
        self.publish("current", version.to_string().as_bytes())?;
        for n in versions {
            if !retained.contains(&n) {
                for ext in ["meta.json", "yaml"] {
                    if let Err(e) = fs::remove_file(self.dir.join(format!("v{n:06}.{ext}"))) {
                        if e.kind() != io::ErrorKind::NotFound {
                            return Err(e.into());
                        }
                    }
                }
            }
        }
        Ok(version)
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn ac_m1_06_interruption() {
    for name in ["v000002.yaml", "v000002.meta.json", "current"] {
        for after in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = ConfigStore::open(dir.path()).unwrap();
            let mut doc: ConfigDocument =
                serde_norway::from_str(include_str!("../tests/fixtures/architecture-6.2.yaml"))
                    .unwrap();
            s.commit(doc.clone(), None, CommitInfo::default()).unwrap();
            s.fault = Some((name.into(), after));
            doc.node.id = "new".into();
            assert!(s
                .commit(doc.clone(), Some(1), CommitInfo::default())
                .is_err());
            drop(s);
            let mut s = ConfigStore::open(dir.path()).unwrap();
            let current = s.current().unwrap().unwrap();
            let published = name == "current" && after;
            let n = if published { 2 } else { 1 };
            assert_eq!(current.doc.version, n);
            assert_eq!(current.meta.version, n);
            assert_eq!(current.doc.node.id == "new", published);
            assert_eq!(s.history().unwrap().len(), n as usize);
            let next = s.commit(doc, Some(n), CommitInfo::default()).unwrap();
            assert_eq!(
                next,
                if name == "v000002.yaml" && !after {
                    2
                } else {
                    3
                }
            );
        }
    }
}
