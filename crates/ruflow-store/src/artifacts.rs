//! Local filesystem artifact repository and artifact-URI resolution.
//!
//! MLflow artifact roots come in a few shapes:
//! * `/abs/path`, `./rel/path`, `file:///abs/path` → local filesystem;
//! * `mlflow-artifacts:/<path>` → "ask the tracking server": when ru-flow *is*
//!   the server (or the desktop app opens the same directory), this maps to
//!   `<artifacts-destination>/<path>`.
//!
//! All relative paths are sanitized so a request can never escape its root.

use ruflow_core::entities::FileInfo;
use ruflow_core::error::{MlflowError, Result};
use ruflow_core::store::ArtifactRepo;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Reject absolute paths and `..` so callers cannot escape the artifact root.
pub fn safe_rel_path(path: &str) -> Result<PathBuf> {
    let p = Path::new(path.trim_start_matches('/'));
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => {
                return Err(MlflowError::invalid(format!(
                    "Invalid path '{path}': must be relative and must not contain '..'"
                )))
            }
        }
    }
    Ok(out)
}

/// `file:///abs`, `file://localhost/abs` and plain paths -> a local path.
fn file_uri_to_path(uri: &str) -> PathBuf {
    let Some(s) = uri.strip_prefix("file://") else {
        return PathBuf::from(uri);
    };
    let s = s.strip_prefix("localhost").unwrap_or(s);
    // file:///C:/abs -> /C:/abs -> C:/abs
    let s = match s.as_bytes() {
        [b'/', drive, b':', ..] if cfg!(windows) && drive.is_ascii_alphabetic() => &s[1..],
        _ => s,
    };
    PathBuf::from(ruflow_core::util::percent_decode(s))
}

/// Absolute `./mlruns`, written the way MLflow stores it in the database: a plain
/// path on Unix, `file:///C:/...` on Windows (Python MLflow can't open a bare `C:\...`).
pub fn default_artifact_root() -> std::io::Result<String> {
    let dir = std::env::current_dir()?.join("mlruns");
    let dir = dir.to_string_lossy();
    Ok(if cfg!(windows) {
        format!("file:///{}", dir.replace('\\', "/"))
    } else {
        dir.into_owned()
    })
}

#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct LocalArtifactRepo {
    /// Where `mlflow-artifacts:/` URIs live on disk (the server's `--artifacts-destination`).
    pub mlflow_artifacts_root: Option<PathBuf>,
}

impl LocalArtifactRepo {
    pub fn new(mlflow_artifacts_root: Option<PathBuf>) -> Self {
        Self {
            mlflow_artifacts_root,
        }
    }

    /// Resolve an artifact root URI to a local directory, if it is local.
    pub fn resolve_root(&self, root_uri: &str) -> Result<PathBuf> {
        if let Some(rest) = root_uri.strip_prefix("mlflow-artifacts:") {
            // mlflow-artifacts:/1/abc  or  mlflow-artifacts://host:port/1/abc
            let rest = if let Some(r) = rest.strip_prefix("//") {
                r.split_once('/').map(|(_, p)| p).unwrap_or("")
            } else {
                rest
            };
            let base = self.mlflow_artifacts_root.as_ref().ok_or_else(|| {
                MlflowError::invalid(format!(
                    "Artifact URI '{root_uri}' needs a tracking server with artifact serving, or --artifacts-destination"
                ))
            })?;
            return Ok(base.join(safe_rel_path(rest)?));
        }
        if root_uri.contains("://") && !root_uri.starts_with("file://") {
            return Err(MlflowError::not_implemented(format!(
                "Artifact store scheme of '{root_uri}' is not supported by the local artifact repository"
            )));
        }
        Ok(file_uri_to_path(root_uri))
    }

    pub fn resolve(&self, root_uri: &str, path: Option<&str>) -> Result<PathBuf> {
        let root = self.resolve_root(root_uri)?;
        Ok(match path.filter(|p| !p.is_empty()) {
            Some(p) => root.join(safe_rel_path(p)?),
            None => root,
        })
    }
}

/// List a local directory as MLflow `FileInfo`s (paths relative to `root`), sorted by path.
pub fn list_dir(root: &Path, dir: &Path) -> Result<Vec<FileInfo>> {
    if !dir.exists() || !dir.is_dir() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let full = entry.path();
        let rel = full
            .strip_prefix(root)
            .unwrap_or(&full)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(FileInfo {
            path: rel,
            is_dir: meta.is_dir(),
            file_size: if meta.is_dir() {
                None
            } else {
                Some(meta.len() as i64)
            },
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

impl ArtifactRepo for LocalArtifactRepo {
    fn list(&self, root_uri: &str, path: Option<&str>) -> Result<Vec<FileInfo>> {
        let root = self.resolve_root(root_uri)?;
        let dir = self.resolve(root_uri, path)?;
        if dir.is_file() {
            return Ok(vec![]); // MLflow returns an empty listing for a file path
        }
        list_dir(&root, &dir)
    }

    fn read(&self, root_uri: &str, path: &str) -> Result<Vec<u8>> {
        let p = self.resolve(root_uri, Some(path))?;
        fs::read(&p).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                MlflowError::not_found(format!("Artifact '{path}' not found"))
            }
            _ => MlflowError::internal(e.to_string()),
        })
    }

    fn write(&self, root_uri: &str, path: &str, data: &[u8]) -> Result<()> {
        let p = self.resolve(root_uri, Some(path))?;
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        // write to a temp file then rename: readers never see a half-written artifact
        let tmp = p.with_extension(format!(
            "{}.ruflow-tmp",
            p.extension().and_then(|e| e.to_str()).unwrap_or("")
        ));
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &p)?;
        Ok(())
    }

    fn delete(&self, root_uri: &str, path: Option<&str>) -> Result<()> {
        let p = self.resolve(root_uri, path)?;
        if p.is_dir() {
            fs::remove_dir_all(&p)?;
        } else if p.exists() {
            fs::remove_file(&p)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_and_sanitizes() {
        let repo = LocalArtifactRepo::new(Some(PathBuf::from("/data/art")));
        assert_eq!(
            repo.resolve_root("mlflow-artifacts:/1/abc/artifacts")
                .unwrap(),
            PathBuf::from("/data/art/1/abc/artifacts")
        );
        assert_eq!(
            repo.resolve_root("mlflow-artifacts://host:5000/1/x")
                .unwrap(),
            PathBuf::from("/data/art/1/x")
        );
        assert_eq!(
            repo.resolve_root("file:///tmp/a").unwrap(),
            PathBuf::from("/tmp/a")
        );
        assert_eq!(
            repo.resolve_root("file:///tmp/my%20runs/100%").unwrap(),
            PathBuf::from("/tmp/my runs/100%")
        );
        assert!(repo.resolve("/tmp/a", Some("../etc/passwd")).is_err());
        assert!(repo.resolve("mlflow-artifacts:/../../etc", None).is_err());
        assert!(repo.resolve_root("s3://bucket/x").is_err());
    }

    #[test]
    fn default_root_is_absolute_and_resolves_to_a_local_dir() {
        let root = default_artifact_root().unwrap();
        let dir = LocalArtifactRepo::default().resolve_root(&root).unwrap();
        assert!(dir.is_absolute(), "{root} -> {}", dir.display());
        assert_eq!(dir, std::env::current_dir().unwrap().join("mlruns"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths() {
        let repo = LocalArtifactRepo::default();
        for uri in ["file:///C:/Users/me/mlruns", "C:/Users/me/mlruns"] {
            assert_eq!(
                repo.resolve_root(uri).unwrap(),
                PathBuf::from(r"C:\Users\me\mlruns")
            );
        }
        for escape in [r"..\x", r"C:\x", r"\x", r"C:x", r"\\server\share\x"] {
            assert!(repo.resolve("C:/root", Some(escape)).is_err(), "{escape}");
        }
    }

    #[test]
    fn write_list_read_delete() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().to_string();
        let repo = LocalArtifactRepo::default();
        repo.write(&root, "a/b.txt", b"hello").unwrap();
        repo.write(&root, "c.json", b"{}").unwrap();
        let top = repo.list(&root, None).unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].path, "a");
        assert!(top[0].is_dir);
        let sub = repo.list(&root, Some("a")).unwrap();
        assert_eq!(sub[0].path, "a/b.txt");
        assert_eq!(sub[0].file_size, Some(5));
        assert_eq!(repo.read(&root, "a/b.txt").unwrap(), b"hello");
        repo.delete(&root, Some("a")).unwrap();
        assert_eq!(repo.list(&root, None).unwrap().len(), 1);
    }
}
