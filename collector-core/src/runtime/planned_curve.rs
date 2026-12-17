use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// 当前计划段的成员 SOC 约束，不持久化；到段末或使能版本变化立即失效。
#[derive(Debug, Clone, Copy)]
pub struct PlanSocConstraint {
    pub charging: bool,
    pub limit: f64,
    pub expires_at: i64,
    pub revision: u64,
}

use sqlx::Row;

use crate::runtime::RuntimeError;

pub struct RuntimePlannedCurve {
    planned_curve_enable: AtomicBool,
    pool: sqlx::SqlitePool,
    revision: AtomicU64,
    soc_constraint: Mutex<Option<PlanSocConstraint>>,
    segment_deadline: Mutex<Option<(i64, u64)>>,
}
impl RuntimePlannedCurve {
    pub async fn new(pool: sqlx::SqlitePool) -> Result<Self, RuntimeError> {
        let enable = read_planed_curve_enable(&pool).await?;
        Ok(Self {
            planned_curve_enable: AtomicBool::new(enable),
            pool,
            revision: AtomicU64::new(0),
            soc_constraint: Mutex::new(None),
            segment_deadline: Mutex::new(None),
        })
    }

    pub async fn set_planned_curve_enable(&self, enable: bool) -> Result<(), RuntimeError> {
        let enable = if enable { 1 } else { 0 };
        let sql_data = sqlx::query(
            "UPDATE t_emu_function
             SET enabled = ?,
                 updated_at = datetime('now', 'localtime')
             WHERE function_code = 'PLAN_CURVE'
             AND deleted_at IS NULL;",
        )
        .bind(enable)
        .execute(&self.pool)
        .await?;
        if sql_data.rows_affected() == 0 {
            return Err(RuntimeError::TableNotFound("t_emu_function".to_string()));
        }
        if self
            .planned_curve_enable
            .swap(enable == 1, Ordering::SeqCst)
            != (enable == 1)
        {
            self.revision.fetch_add(1, Ordering::SeqCst);
            *self.soc_constraint.lock() = None;
        }
        Ok(())
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    pub fn set_segment_deadline(&self, deadline: i64, revision: u64) {
        *self.segment_deadline.lock() = Some((deadline, revision));
    }

    /// 旧计划段结束或关闭后重新开启，下一段接管前必须停止旧目标。
    pub fn segment_expired(&self, now: i64) -> bool {
        self.segment_deadline
            .lock()
            .is_some_and(|(end, revision)| now >= end || revision != self.revision())
    }

    pub fn set_soc_constraint(&self, constraint: Option<PlanSocConstraint>) {
        *self.soc_constraint.lock() = constraint;
    }

    pub fn soc_constraint(&self, now: i64) -> Option<PlanSocConstraint> {
        self.soc_constraint.lock().filter(|c| {
            self.get_planned_curve_enable() && c.revision == self.revision() && now < c.expires_at
        })
    }

    pub fn get_planned_curve_enable(&self) -> bool {
        self.planned_curve_enable
            .load(std::sync::atomic::Ordering::Relaxed)
    }
}

async fn read_planed_curve_enable(pool: &sqlx::SqlitePool) -> Result<bool, RuntimeError> {
    let data = sqlx::query(
        "SELECT function_code, function_name, enabled
         FROM t_emu_function
         WHERE function_code = 'PLAN_CURVE'
           AND deleted_at IS NULL;",
    )
    .fetch_optional(pool)
    .await?;
    let enable = match data {
        Some(row) => row.try_get("enabled")?,
        None => false,
    };
    Ok(enable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn segment_expires_and_disable_reenable_cannot_restore_old_constraint() {
        let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE t_emu_function (function_code TEXT, function_name TEXT, enabled INTEGER, updated_at TEXT, deleted_at TEXT)")
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO t_emu_function (function_code, enabled) VALUES ('PLAN_CURVE', 1)")
            .execute(&pool)
            .await
            .unwrap();
        let plan = RuntimePlannedCurve::new(pool).await.unwrap();
        let c = PlanSocConstraint {
            charging: true,
            limit: 80.0,
            expires_at: 100,
            revision: plan.revision(),
        };
        plan.set_soc_constraint(Some(c));
        plan.set_segment_deadline(100, c.revision);
        assert!(plan.soc_constraint(99).is_some());
        assert!(!plan.segment_expired(99));
        assert!(plan.soc_constraint(100).is_none());
        assert!(plan.segment_expired(100));
        plan.set_planned_curve_enable(false).await.unwrap();
        plan.set_planned_curve_enable(true).await.unwrap();
        assert!(plan.soc_constraint(99).is_none());
        assert!(plan.segment_expired(99));
        // 即使旧查询完成后才写回，也不能恢复旧版本约束。
        plan.set_soc_constraint(Some(c));
        assert!(plan.soc_constraint(99).is_none());
        let c = PlanSocConstraint {
            revision: plan.revision(),
            ..c
        };
        plan.set_soc_constraint(Some(c));
        plan.set_segment_deadline(100, c.revision);
        assert!(plan.soc_constraint(99).is_some());
        assert!(!plan.segment_expired(99));
        plan.set_soc_constraint(None);
        assert!(plan.soc_constraint(99).is_none());
    }
}
