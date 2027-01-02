//! Artifact access for clients: `mlflow-artifacts:` URIs go through the tracking
//! server's artifact proxy; plain paths / `file://` URIs are read directly.

use crate::rest::RestStore;
use ruflow_core::entities::FileInfo;
use ruflow_core::error::Result;
use ruflow_core::store::ArtifactRepo;
use ruflow_store::{LocalArtifactRepo, SqliteStore};
use std::sync::Arc;

/// Routes artifact operations by URI scheme, like Python's `get_artifact_repository`.
pub struct ClientArtifactRepo {
    rest: Option<RestStore>,
    local: LocalArtifactRepo,
    /// The local database that the artifacts belong to.
    store: Option<Arc<SqliteStore>>,
}

/// `mlflow-artifacts:/a/b` and `mlflow-artifacts://host:port/a/b` -> `a/b`.
pub fn proxied_prefix(root_uri: &str) -> Option<String> {
    let rest = root_uri.strip_prefix("mlflow-artifacts:")?;
    let path = if let Some(after) = rest.strip_prefix("//") {
        after.find('/').map(|i| &after[i..]).unwrap_or("")
    } else {
        rest
    };
    Some(path.trim_matches('/').to_string())
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{}/{}", a.trim_end_matches('/'), b.trim_start_matches('/')),
    }
}

impl ClientArtifactRepo {
    /// `proxied_root` is where `mlflow-artifacts:` URIs live on disk when there is no
    /// server to proxy them (a local DB written by `ruflow server` / `mlflow server`).
    pub fn new(rest: Option<RestStore>, proxied_root: Option<std::path::PathBuf>) -> Self {
        ClientArtifactRepo {
            rest,
            local: LocalArtifactRepo::new(proxied_root),
            store: None,
        }
    }

    /// Artifacts can't change while `store` is read-only.
    pub(crate) fn of_store(
        store: Arc<SqliteStore>,
        proxied_root: Option<std::path::PathBuf>,
    ) -> Self {
        ClientArtifactRepo {
            store: Some(store),
            ..Self::new(None, proxied_root)
        }
    }

    fn check_writable(&self) -> Result<()> {
        self.store.as_ref().map_or(Ok(()), |s| s.check_writable())
    }

    fn remote(&self, root_uri: &str) -> Option<(&RestStore, String)> {
        let prefix = proxied_prefix(root_uri)?;
        self.rest.as_ref().map(|r| (r, prefix))
    }
}

impl ArtifactRepo for ClientArtifactRepo {
    fn list(&self, root_uri: &str, path: Option<&str>) -> Result<Vec<FileInfo>> {
        let Some((rest, prefix)) = self.remote(root_uri) else {
            return self.local.list(root_uri, path);
        };
        let rel = path.unwrap_or("").trim_matches('/');
        let files = rest.artifacts_list(&join(&prefix, rel))?;
        // The server returns names relative to the listed dir; make them relative to the root.
        Ok(files
            .into_iter()
            .map(|f| FileInfo {
                path: join(rel, &f.path),
                ..f
            })
            .collect())
    }

    fn read(&self, root_uri: &str, path: &str) -> Result<Vec<u8>> {
        match self.remote(root_uri) {
            Some((rest, prefix)) => rest.artifacts_download(&join(&prefix, path)),
            None => self.local.read(root_uri, path),
        }
    }

    fn write(&self, root_uri: &str, path: &str, data: &[u8]) -> Result<()> {
        self.check_writable()?;
        match self.remote(root_uri) {
            Some((rest, prefix)) => rest.artifacts_upload(&join(&prefix, path), data),
            None => self.local.write(root_uri, path, data),
        }
    }

    fn delete(&self, root_uri: &str, path: Option<&str>) -> Result<()> {
        self.check_writable()?;
        match self.remote(root_uri) {
            Some((rest, prefix)) => rest.artifacts_delete(&join(&prefix, path.unwrap_or(""))),
            None => self.local.delete(root_uri, path),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefixes() {
        assert_eq!(
            proxied_prefix("mlflow-artifacts:/1/abc/artifacts").unwrap(),
            "1/abc/artifacts"
        );
        assert_eq!(
            proxied_prefix("mlflow-artifacts://h:5000/1/x").unwrap(),
            "1/x"
        );
        assert!(proxied_prefix("/tmp/x").is_none());
    }
}
