//! 首次启动初始化：用户表为空时创建初始超级管理员。
//!
//! 密码随机生成，只在本次启动的日志里出现一次，不写入任何文件以外的地方，也不固定在
//! 代码或初始化脚本中。登录后应立即修改。

use argon2::{
    Argon2,
    password_hash::{
        PasswordHasher, SaltString,
        rand_core::{OsRng, RngCore},
    },
};
use sqlx::SqlitePool;

/// 初始账号名。
pub const INITIAL_ACCOUNT: &str = "admin";
const PASSWORD_LEN: usize = 16;
/// 去掉了易混淆的 0/O、1/l/I。
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";

fn random_password() -> String {
    // 拒绝采样，避免取模偏差。
    let limit = u32::MAX - u32::MAX % ALPHABET.len() as u32;
    let mut out = String::with_capacity(PASSWORD_LEN);
    while out.len() < PASSWORD_LEN {
        let v = OsRng.next_u32();
        if v < limit {
            out.push(ALPHABET[(v % ALPHABET.len() as u32) as usize] as char);
        }
    }
    out
}

#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    #[error("数据库错误: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("密码加密失败: {0}")]
    Hash(String),
    #[error("生成密码的任务异常: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// 用户表**完全为空**（含已软删除的记录）时创建初始超级管理员，返回生成的密码；
/// 否则不做任何事、返回 None。
///
/// 只看“完全为空”而不看“没有有效用户”：已有记录（哪怕都已删除）说明系统被使用过，
/// 不应自动造出新的管理员账号。
pub async fn ensure_initial_admin(pool: &SqlitePool) -> Result<Option<String>, BootstrapError> {
    let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM t_user")
        .fetch_one(pool)
        .await?;
    if n > 0 {
        return Ok(None);
    }
    let password = random_password();
    let p = password.clone();
    let hash = tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(p.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| BootstrapError::Hash(e.to_string()))
    })
    .await??;
    // 条件插入：并发启动时只有一个能插入成功。
    let r = sqlx::query(
        "INSERT INTO t_user (name, account, password, role)
         SELECT '初始管理员', ?, ?, 'super_admin'
         WHERE NOT EXISTS (SELECT 1 FROM t_user)",
    )
    .bind(INITIAL_ACCOUNT)
    .bind(hash)
    .execute(pool)
    .await?;
    Ok((r.rows_affected() == 1).then_some(password))
}

/// 应用启动时调用：需要时创建初始管理员，并把一次性密码写入日志。
pub async fn bootstrap(pool: &SqlitePool) -> Result<(), BootstrapError> {
    if let Some(password) = ensure_initial_admin(pool).await? {
        tracing::warn!(
            "已创建初始超级管理员：账号 `{INITIAL_ACCOUNT}`，密码 `{password}`。\
             该密码只显示这一次，请登录后立即修改"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::{PasswordHash, PasswordVerifier};

    async fn pool() -> SqlitePool {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        collector_core::utils::database::apply_schema(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn creates_admin_only_on_empty_table_with_working_password() {
        let pool = pool().await;
        let password = ensure_initial_admin(&pool).await.unwrap().expect("空表应创建");
        assert_eq!(password.len(), PASSWORD_LEN);
        assert!(password.bytes().all(|b| ALPHABET.contains(&b)));
        let (account, role, hash): (String, String, String) =
            sqlx::query_as("SELECT account, role, password FROM t_user")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((account.as_str(), role.as_str()), (INITIAL_ACCOUNT, "super_admin"));
        let parsed = PasswordHash::new(&hash).unwrap();
        assert!(Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok());
        // 第二次启动不再创建，也不改密码
        assert_eq!(ensure_initial_admin(&pool).await.unwrap(), None);
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM t_user")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn existing_or_soft_deleted_users_prevent_bootstrap() {
        let pool = pool().await;
        sqlx::query(
            "INSERT INTO t_user (account, password, role, deleted_at)
             VALUES ('old', 'h', 'admin', datetime('now'))",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(ensure_initial_admin(&pool).await.unwrap(), None);
    }

    #[test]
    fn passwords_differ() {
        assert_ne!(random_password(), random_password());
    }
}
