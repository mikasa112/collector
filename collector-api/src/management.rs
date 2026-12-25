//! Explicit paths and serialized file commits for the running application instance.
use crate::services::{ServiceError, ServiceResult};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::Mutex;

pub struct Management {
    pub config: PathBuf,
    pub scripts: PathBuf,
    pub backups: PathBuf,
    pub active_config: String,
    pub files: Arc<FileStore>,
    /// 站级控制句柄；未启用站级控制时为 None，相关接口返回 503。
    pub control: Option<collector_control::ControlHandle>,
    pub point_catalog: crate::point_catalog::PointCatalog,
}

impl Management {
    pub fn with_point_catalog(mut self, catalog: crate::point_catalog::PointCatalog) -> Self {
        self.point_catalog = catalog;
        self
    }

    pub fn with_control(mut self, control: Option<collector_control::ControlHandle>) -> Self {
        self.control = control;
        self
    }

    pub fn new(config: PathBuf, scripts: PathBuf, active_config: String) -> std::io::Result<Self> {
        let cwd = std::env::current_dir()?;
        let config = if config.is_absolute() {
            config
        } else {
            cwd.join(config)
        };
        let scripts = if scripts.is_absolute() {
            scripts
        } else {
            cwd.join(scripts)
        };
        let backups = config.parent().unwrap_or(&cwd).join("backups");
        Ok(Self {
            config,
            scripts,
            backups,
            active_config,
            files: Arc::new(FileStore::default()),
            control: None,
            point_catalog: Default::default(),
        })
    }
}

#[derive(Default)]
pub struct FileStore {
    lock: Arc<Mutex<()>>,
}

pub enum WriteMode {
    Create,
    Replace(String),
    Delete(String),
}

impl FileStore {
    /// Compare-and-write under the application writer lock. External writers must stop the
    /// service or use this API; cross-process editing is intentionally not supported.
    pub async fn commit(
        &self,
        path: PathBuf,
        mode: WriteMode,
        content: String,
        backup: Option<PathBuf>,
    ) -> ServiceResult<()> {
        let guard = self.lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _guard = guard; // Keep serialization even if the requesting HTTP task is cancelled.
            let old = match std::fs::read_to_string(&path) {
                Ok(value) => Some(value),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            match &mode {
                WriteMode::Create if old.is_some() => {
                    return Err(ServiceError::already_exists("文件已存在"));
                }
                WriteMode::Replace(expected) | WriteMode::Delete(expected) => match &old {
                    None => return Err(ServiceError::not_found("文件不存在")),
                    Some(current) if current != expected => {
                        return Err(ServiceError::already_exists(
                            "文件已被修改，请重新加载后合并；当前草稿未保存",
                        ));
                    }
                    _ => {}
                },
                _ => {}
            }
            if let (Some(dir), Some(old)) = (backup, &old) {
                std::fs::create_dir_all(&dir)?;
                let name = format!(
                    "{}_{}_{}.json",
                    chrono::Utc::now().format("%Y%m%d_%H%M%S_%f"),
                    std::process::id(),
                    next_id()
                );
                atomic_write(&dir.join(name), old, true)?;
            }
            if matches!(mode, WriteMode::Delete(_)) {
                std::fs::remove_file(&path)?;
                sync_parent(&path)?;
            } else {
                atomic_write(&path, &content, matches!(mode, WriteMode::Create))?;
            }
            Ok(())
        })
        .await?
    }
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn atomic_write(path: &Path, content: &str, create: bool) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let (temp, mut file) = loop {
        let candidate = parent.join(format!(
            ".collector-{}-{}.tmp",
            std::process::id(),
            next_id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => break (Temporary(candidate), file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    drop(file);
    if create {
        std::fs::hard_link(&temp.0, path)?;
    } else {
        std::fs::rename(&temp.0, path)?;
    }
    drop(temp);
    sync_parent(path)
}

fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn concurrent_edits_conflict_and_preserve_complete_content() {
        let root = std::env::temp_dir().join(format!(
            "collector-files-{}-{}",
            std::process::id(),
            next_id()
        ));
        let path = root.join("config.json");
        let store = FileStore::default();
        store
            .commit(path.clone(), WriteMode::Create, "old".into(), None)
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            store.commit(
                path.clone(),
                WriteMode::Replace("old".into()),
                "first".into(),
                Some(root.join("backups"))
            ),
            store.commit(
                path.clone(),
                WriteMode::Replace("old".into()),
                "second".into(),
                Some(root.join("backups"))
            )
        );
        assert_ne!(a.is_ok(), b.is_ok());
        let current = std::fs::read_to_string(&path).unwrap();
        assert!(current == "first" || current == "second");
        assert_eq!(std::fs::read_dir(root.join("backups")).unwrap().count(), 1);
        assert!(
            store
                .commit(path.clone(), WriteMode::Create, "overwrite".into(), None)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        store
            .commit(
                path.clone(),
                WriteMode::Replace(current),
                "third".into(),
                Some(root.join("backups")),
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read_dir(root.join("backups")).unwrap().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
