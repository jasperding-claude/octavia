use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc};
use subtle::ConstantTimeEq;
use tokio::{fs, io::AsyncWriteExt, sync::RwLock};

#[derive(
    Clone, Copy, Debug, Serialize, Deserialize, schemars::JsonSchema, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Operator,
    Engineer,
    Admin,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Token {
    pub name: String,
    pub role: Role,
    hash: String,
    pub created: i64,
    pub revoked: bool,
}
#[derive(Clone)]
pub(crate) struct Auth {
    dir: PathBuf,
    tokens: Arc<RwLock<Vec<Token>>>,
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
async fn private(path: PathBuf, data: &[u8]) -> Result<()> {
    let mut opts = fs::OpenOptions::new();
    #[cfg(unix)]
    opts.mode(0o600);
    let mut f = opts.create_new(true).write(true).open(path).await?;
    f.write_all(data).await?;
    f.sync_all().await?;
    Ok(())
}
impl Auth {
    pub async fn open(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir).await?;
        let path = dir.join("tokens.json");
        let first = !fs::try_exists(&path).await?;
        let tokens = if first {
            vec![]
        } else {
            serde_json::from_slice(&fs::read(path).await?)?
        };
        let auth = Self {
            dir,
            tokens: Arc::new(RwLock::new(tokens)),
        };
        if first {
            auth.change("admin".into(), Some(Role::Admin)).await?;
        }
        Ok(auth)
    }
    pub async fn lookup(&self, header: &str) -> Option<Token> {
        let raw = header.strip_prefix("Bearer ")?;
        if raw.len() != 47 || !raw.starts_with("oct_") {
            return None;
        }
        let hash = digest(raw.as_bytes());
        self.tokens
            .read()
            .await
            .iter()
            .find(|t| bool::from(t.hash.as_bytes().ct_eq(hash.as_bytes())) && !t.revoked)
            .cloned()
    }
    pub async fn list(&self) -> Vec<Token> {
        self.tokens.read().await.clone()
    }
    pub async fn change(&self, name: String, role: Option<Role>) -> Result<Option<String>> {
        ensure!(!name.trim().is_empty(), "empty token name");
        let mut lock = self.tokens.write().await;
        let mut next = lock.clone();
        let existing = next.iter_mut().find(|t| t.name == name);
        let raw = if let Some(role) = role {
            ensure!(existing.is_none(), "duplicate token name");
            let raw = format!("oct_{}", URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>()));
            if lock.is_empty() {
                private(self.dir.join("admin.token"), raw.as_bytes()).await?;
            }
            next.push(Token {
                name,
                role,
                created: super::now(),
                hash: digest(raw.as_bytes()),
                revoked: false,
            });
            Some(raw)
        } else {
            existing.context("unknown token")?.revoked = true;
            None
        };
        let tmp = self.dir.join(uuid::Uuid::new_v4().to_string());
        private(tmp.clone(), &serde_json::to_vec(&next)?).await?;
        fs::rename(tmp, self.dir.join("tokens.json")).await?;
        *lock = next;
        Ok(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn ac_m7_03_persistence() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().to_path_buf();
        let auth = Auth::open(dir.clone()).await?;
        let file = dir.join("admin.token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).await?.permissions().mode() & 0o777,
                0o600
            );
        }
        let admin = fs::read_to_string(file).await?;
        let key = auth
            .change("test".into(), Some(Role::Viewer))
            .await?
            .context("missing token")?;
        let data = fs::read_to_string(dir.join("tokens.json")).await?;
        assert!(!data.contains(&key) && !data.contains(&admin));
        auth.change("test".into(), None).await?;
        let auth = Auth::open(dir).await?;
        assert!(auth.lookup(&format!("Bearer {key}")).await.is_none());
        assert_eq!(
            auth.lookup(&format!("Bearer {admin}"))
                .await
                .context("missing admin")?
                .role,
            Role::Admin
        );
        Ok(())
    }
}
