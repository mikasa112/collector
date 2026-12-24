use sqlx::ConnectOptions;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// 管理数据库结构，启动时执行。必须幂等，见文件头说明。
const SCHEMA: &str = include_str!("schema.sql");

/// 启动后必须存在的表。缺任何一张都说明结构初始化失败，直接报错而不是等到使用时才失败。
const REQUIRED_TABLES: [&str; 5] = [
    "t_user",
    "t_alarm",
    "t_field_binding_override",
    "t_project_info",
    "t_operation_log",
];

/// 全局数据库连接池
static DB_POOL: OnceLock<SqlitePool> = OnceLock::new();

#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("io error: {0}")]
    IoError(#[from] tokio::io::Error),
    #[error("sqlx error: {0}")]
    SqlxError(#[from] sqlx::Error),
    #[error("conn pool already initialized")]
    ConnPoolAlreadyInitialized,
    #[error("conn pool not initialized")]
    ConnPoolNotInitialized,
    #[error("数据库 {path} 缺少数据表: {}", .missing.join(", "))]
    MissingTables { path: String, missing: Vec<String> },
}

/// 数据库配置
#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// 数据库文件路径。相对路径按进程工作目录解析；应用应通过
    /// [`DatabaseConfig::resolve`] 改为相对配置文件目录。
    pub path: String,
    /// 最大连接数
    pub max_connections: u32,
    /// 最小连接数
    pub min_connections: u32,
    /// 连接超时时间（秒）
    pub connect_timeout: u64,
    /// 空闲连接超时时间（秒）
    pub idle_timeout: u64,
}

impl DatabaseConfig {
    /// 按配置文件所在目录解析相对路径：数据库跟随配置，不随进程从哪个目录启动而变化。
    pub fn resolve(mut self, config_file: &Path) -> Self {
        let p = Path::new(&self.path);
        if p.is_relative() {
            let base = config_file.parent().unwrap_or(Path::new("."));
            self.path = base.join(p).to_string_lossy().into_owned();
        }
        self
    }

    /// 应用使用的数据库位置：默认在配置文件旁边。
    ///
    /// 兼容旧部署：旧版本把数据库放在进程工作目录（`./data.db`）。若配置文件旁边还没有数据库，
    /// 而工作目录下有非空的旧库，继续使用旧库并告警，避免升级后打开一个空库、看起来像数据丢失。
    /// 要迁移到新位置，停机后把旧库移动到配置文件旁边即可。
    pub fn locate(config_file: &Path) -> Self {
        let legacy = Self::default();
        let preferred = legacy.clone().resolve(config_file);
        let same = display_path(&preferred.path) == display_path(&legacy.path);
        let non_empty = |p: &str| std::fs::metadata(p).is_ok_and(|m| m.len() > 0);
        if !same && !Path::new(&preferred.path).exists() && non_empty(&legacy.path) {
            tracing::warn!(
                legacy = %display_path(&legacy.path).display(),
                preferred = %display_path(&preferred.path).display(),
                "使用工作目录下的旧数据库；新版本默认放在配置文件旁边，停机后移动过去即可"
            );
            return legacy;
        }
        preferred
    }
}

/// 绝对路径（文件尚不存在时按父目录规范化），用于日志与错误信息。
fn display_path(path: &str) -> PathBuf {
    let p = Path::new(path);
    std::fs::canonicalize(p)
        .or_else(|_| {
            let parent = p
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            std::fs::canonicalize(parent).map(|d| d.join(p.file_name().unwrap_or_default()))
        })
        .unwrap_or_else(|_| p.to_path_buf())
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            path: "./data.db".to_string(),
            max_connections: 10,
            min_connections: 2,
            connect_timeout: 30,
            idle_timeout: 600,
        }
    }
}

/// 初始化数据库连接池，并建立管理数据库结构（幂等）。
///
/// 文件不存在时新建；新建或旧库缺表时按 `schema.sql` 补建，补建后仍缺表则报错。
/// 初始账号不在这里创建（密码哈希属于 API 层），见 `collector_api::bootstrap`。
pub async fn init_database(config: DatabaseConfig) -> Result<SqlitePool, DatabaseError> {
    let shown = display_path(&config.path);
    let existed = Path::new(&config.path).exists();
    // 确保数据库目录存在
    if let Some(parent) = std::path::Path::new(&config.path).parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    // 配置 SQLite 连接选项
    let options = SqliteConnectOptions::new()
        .filename(&config.path)
        .create_if_missing(true)
        .disable_statement_logging();

    // 创建连接池
    let pool = SqlitePoolOptions::new()
        .max_connections(config.max_connections)
        .min_connections(config.min_connections)
        .acquire_timeout(Duration::from_secs(config.connect_timeout))
        .idle_timeout(Duration::from_secs(config.idle_timeout))
        .connect_with(options)
        .await?;

    apply_schema(&pool).await?;
    let missing = missing_tables(&pool).await?;
    if !missing.is_empty() {
        return Err(DatabaseError::MissingTables {
            path: shown.display().to_string(),
            missing,
        });
    }
    if existed {
        tracing::info!(path = %shown.display(), "数据库已打开");
    } else {
        tracing::warn!(path = %shown.display(), "数据库文件不存在，已新建并初始化数据结构");
    }

    // 设置全局连接池
    DB_POOL
        .set(pool.clone())
        .map_err(|_| DatabaseError::ConnPoolAlreadyInitialized)?;

    Ok(pool)
}

/// 执行管理数据库结构脚本。脚本只含 `CREATE ... IF NOT EXISTS`，对已有库不做修改。
pub async fn apply_schema(pool: &SqlitePool) -> Result<(), DatabaseError> {
    sqlx::raw_sql(SCHEMA).execute(pool).await?;
    Ok(())
}

async fn missing_tables(pool: &SqlitePool) -> Result<Vec<String>, DatabaseError> {
    let mut missing = Vec::new();
    for t in REQUIRED_TABLES {
        let found: Option<(String,)> =
            sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(t)
                .fetch_optional(pool)
                .await?;
        if found.is_none() {
            missing.push(t.to_string());
        }
    }
    Ok(missing)
}

/// 获取数据库连接池
pub fn get_database() -> Result<SqlitePool, DatabaseError> {
    let pool = DB_POOL
        .get()
        .cloned()
        .ok_or_else(|| DatabaseError::ConnPoolNotInitialized)?;
    Ok(pool)
}

/// 关闭数据库连接池
pub async fn close_database() {
    if let Some(pool) = DB_POOL.get() {
        pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn memory() -> SqlitePool {
        SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn schema_creates_all_required_tables_and_is_idempotent() {
        let pool = memory().await;
        assert_eq!(
            missing_tables(&pool).await.unwrap().len(),
            REQUIRED_TABLES.len()
        );
        apply_schema(&pool).await.unwrap();
        assert!(missing_tables(&pool).await.unwrap().is_empty());
        sqlx::query("INSERT INTO t_project_info (key, value) VALUES ('name', 'x')")
            .execute(&pool)
            .await
            .unwrap();
        // 再执行一次：不报错、不清数据
        apply_schema(&pool).await.unwrap();
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM t_project_info")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn existing_database_from_old_dump_is_accepted() {
        // 旧版 docs/data.sql 导出的库：表已存在，可能缺 t_operation_log。
        let pool = memory().await;
        sqlx::raw_sql(
            "CREATE TABLE t_user (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT,
                 account TEXT NOT NULL UNIQUE, password TEXT NOT NULL,
                 role TEXT NOT NULL DEFAULT 'user', created_at DATETIME,
                 updated_at DATETIME, deleted_at DATETIME);
             INSERT INTO t_user (account, password, role) VALUES ('old', 'h', 'admin');",
        )
        .execute(&pool)
        .await
        .unwrap();
        apply_schema(&pool).await.unwrap();
        assert!(missing_tables(&pool).await.unwrap().is_empty(), "缺的表被补上");
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM t_user")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1, "已有数据保留");
    }

    #[test]
    fn relative_path_follows_config_file_directory() {
        let cfg = DatabaseConfig {
            path: "data.db".into(),
            ..Default::default()
        };
        let r = cfg.clone().resolve(Path::new("/opt/emu/config/config.json"));
        assert_eq!(r.path, "/opt/emu/config/data.db");
        let abs = DatabaseConfig {
            path: "/var/lib/emu/data.db".into(),
            ..Default::default()
        }
        .resolve(Path::new("/opt/emu/config/config.json"));
        assert_eq!(abs.path, "/var/lib/emu/data.db", "绝对路径不变");
        let bare = cfg.resolve(Path::new("config.json"));
        assert_eq!(bare.path, "data.db", "配置文件在当前目录时等同当前目录");
    }
}
