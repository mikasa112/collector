//! 控制模块的持久化：运行参数、电价表、计划曲线。SQLite，表由本模块创建与独占。
//!
//! 运行参数只保存需要跨重启保持的部分（急停锁存、限值、投退、调节与均衡参数）；
//! 控制权、控制模式、给定值不保存，重启后回到就地、手动、0。

use serde::{Deserialize, Serialize};
use sqlx::{Row, SqlitePool};

use crate::events::{Draft, Event, EventKind, Level};
use crate::model::ControlState;
use crate::schedule::{PlanCurve, Tariff};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("数据库错误: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("数据格式错误: {0}")]
    Json(#[from] serde_json::Error),
    #[error("曲线 {0} 不存在")]
    NotFound(u32),
}

pub type StoreResult<T> = Result<T, StoreError>;

/// 跨重启保持的运行参数。新增字段必须带 `#[serde(default)]`，旧数据才能读出。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Persisted {
    pub estop_active: bool,
    pub soc_min: f64,
    pub soc_max: f64,
    pub demand_limit: f64,
    pub antireflux_limit: f64,
    pub antireflux_enable: bool,
    pub pfr_enable: bool,
    pub agc_enable: bool,
    pub avc_enable: bool,
    pub auto_strategy: u8,
    pub standby_enable: bool,
    pub soc_balance_ctrl: u32,
    pub power_deadband: f64,
    pub power_period: f64,
    pub power_ramp: f64,
    pub soc_balance_deadband: f64,
    pub trickle_chg_soc: f64,
    pub trickle_dis_soc: f64,
    pub q_mode: u8,
    pub pq_priority: u8,
    pub run_mode: u8,
}

impl Default for Persisted {
    fn default() -> Self {
        Self::from_state(&ControlState::default())
    }
}

impl Persisted {
    pub fn from_state(c: &ControlState) -> Self {
        Self {
            estop_active: c.estop_active,
            soc_min: c.soc_min,
            soc_max: c.soc_max,
            demand_limit: c.demand_limit,
            antireflux_limit: c.antireflux_limit,
            antireflux_enable: c.antireflux_enable,
            pfr_enable: c.pfr_enable,
            agc_enable: c.agc_enable,
            avc_enable: c.avc_enable,
            auto_strategy: c.auto_strategy,
            standby_enable: c.standby_enable,
            soc_balance_ctrl: c.soc_balance_ctrl,
            power_deadband: c.power_deadband,
            power_period: c.power_period,
            power_ramp: c.power_ramp,
            soc_balance_deadband: c.soc_balance_deadband,
            trickle_chg_soc: c.trickle_chg_soc,
            trickle_dis_soc: c.trickle_dis_soc,
            q_mode: c.q_mode.code(),
            pq_priority: c.pq_priority.code(),
            run_mode: c.run_mode.code(),
        }
    }

    /// 写回控制状态。枚举码无效时保留原值（数据被手工改坏时不至于启动失败）。
    pub fn apply(&self, c: &mut ControlState) {
        use crate::model::{PqPriority, QMode, RunMode};
        c.estop_active = self.estop_active;
        c.soc_min = self.soc_min;
        c.soc_max = self.soc_max;
        c.demand_limit = self.demand_limit;
        c.antireflux_limit = self.antireflux_limit;
        c.antireflux_enable = self.antireflux_enable;
        c.pfr_enable = self.pfr_enable;
        c.agc_enable = self.agc_enable;
        c.avc_enable = self.avc_enable;
        c.auto_strategy = self.auto_strategy;
        c.standby_enable = self.standby_enable;
        c.soc_balance_ctrl = self.soc_balance_ctrl;
        c.power_deadband = self.power_deadband;
        c.power_period = self.power_period;
        c.power_ramp = self.power_ramp;
        c.soc_balance_deadband = self.soc_balance_deadband;
        c.trickle_chg_soc = self.trickle_chg_soc;
        c.trickle_dis_soc = self.trickle_dis_soc;
        c.q_mode = QMode::from_f64(f64::from(self.q_mode)).unwrap_or(c.q_mode);
        c.pq_priority = PqPriority::from_f64(f64::from(self.pq_priority)).unwrap_or(c.pq_priority);
        c.run_mode = RunMode::from_f64(f64::from(self.run_mode)).unwrap_or(c.run_mode);
        if c.estop_active {
            c.protect_latched = true;
            c.protect_code |= crate::model::protect_code::ESTOP;
        }
    }
}

/// 持久化存储。每类数据一个键值行，值为 JSON：数据量小、整体读写，不需要细粒度表结构。
#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
}

const KEY_PARAMS: &str = "params";
const KEY_TARIFF: &str = "tariff";
const KEY_ENERGY: &str = "energy";

impl Store {
    /// 建表（幂等）。
    pub async fn open(pool: SqlitePool) -> StoreResult<Self> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS t_control_kv (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_by TEXT,
                updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS t_control_curve (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                value TEXT NOT NULL,
                updated_by TEXT,
                updated_at DATETIME DEFAULT (datetime('now', 'localtime'))
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS t_control_event (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                at TEXT NOT NULL,
                kind TEXT NOT NULL,
                level TEXT NOT NULL,
                message TEXT NOT NULL
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS i_control_event_kind ON t_control_event (kind, id)",
        )
        .execute(&pool)
        .await?;
        Ok(Self { pool })
    }

    async fn get<T: for<'de> Deserialize<'de>>(&self, key: &str) -> StoreResult<Option<T>> {
        let row = sqlx::query("SELECT value FROM t_control_kv WHERE key = ?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(r) => Ok(Some(serde_json::from_str(r.get::<&str, _>("value"))?)),
            None => Ok(None),
        }
    }

    async fn put<T: Serialize>(&self, key: &str, value: &T, by: Option<&str>) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO t_control_kv (key, value, updated_by) VALUES (?, ?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                 updated_by = excluded.updated_by,
                 updated_at = datetime('now', 'localtime')",
        )
        .bind(key)
        .bind(serde_json::to_string(value)?)
        .bind(by)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn load_params(&self) -> StoreResult<Option<Persisted>> {
        self.get(KEY_PARAMS).await
    }

    pub async fn save_params(&self, p: &Persisted) -> StoreResult<()> {
        self.put(KEY_PARAMS, p, None).await
    }

    pub async fn load_energy(&self) -> StoreResult<Option<crate::energy::Energy>> {
        self.get(KEY_ENERGY).await
    }

    pub async fn save_energy(&self, e: &crate::energy::Energy) -> StoreResult<()> {
        self.put(KEY_ENERGY, e, None).await
    }

    pub async fn load_tariff(&self) -> StoreResult<Tariff> {
        Ok(self.get(KEY_TARIFF).await?.unwrap_or_default())
    }

    pub async fn save_tariff(&self, t: &Tariff, by: Option<&str>) -> StoreResult<()> {
        self.put(KEY_TARIFF, t, by).await
    }

    pub async fn load_curves(&self) -> StoreResult<Vec<PlanCurve>> {
        let rows = sqlx::query("SELECT id, value FROM t_control_curve ORDER BY id")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|r| {
                let mut c: PlanCurve = serde_json::from_str(r.get::<&str, _>("value"))?;
                c.id = r.get::<i64, _>("id") as u32;
                Ok(c)
            })
            .collect()
    }

    /// `curve.id == 0` 新建并返回新 id，否则更新。
    pub async fn save_curve(&self, curve: &PlanCurve, by: Option<&str>) -> StoreResult<u32> {
        let value = serde_json::to_string(curve)?;
        if curve.id == 0 {
            let r = sqlx::query("INSERT INTO t_control_curve (value, updated_by) VALUES (?, ?)")
                .bind(value)
                .bind(by)
                .execute(&self.pool)
                .await?;
            Ok(r.last_insert_rowid() as u32)
        } else {
            let r = sqlx::query(
                "UPDATE t_control_curve SET value = ?, updated_by = ?,
                     updated_at = datetime('now', 'localtime') WHERE id = ?",
            )
            .bind(value)
            .bind(by)
            .bind(curve.id)
            .execute(&self.pool)
            .await?;
            if r.rows_affected() == 0 {
                return Err(StoreError::NotFound(curve.id));
            }
            Ok(curve.id)
        }
    }

    pub async fn delete_curve(&self, id: u32) -> StoreResult<()> {
        let r = sqlx::query("DELETE FROM t_control_curve WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        if r.rows_affected() == 0 {
            return Err(StoreError::NotFound(id));
        }
        Ok(())
    }

    /// 批量写入事件，并只保留最近 `keep` 条。
    pub async fn append_events(&self, events: &[(String, Draft)], keep: u32) -> StoreResult<()> {
        if events.is_empty() {
            return Ok(());
        }
        let mut tx = self.pool.begin().await?;
        for (at, e) in events {
            sqlx::query(
                "INSERT INTO t_control_event (at, kind, level, message) VALUES (?, ?, ?, ?)",
            )
            .bind(at)
            .bind(e.kind.as_str())
            .bind(e.level.as_str())
            .bind(&e.message)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "DELETE FROM t_control_event WHERE id <= (SELECT MAX(id) FROM t_control_event) - ?",
        )
        .bind(keep)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// 按 id 倒序分页：`before` 为上一页最小 id（不含），`kind`、`min_level` 可选过滤。
    pub async fn list_events(&self, q: &EventQuery) -> StoreResult<Vec<Event>> {
        let levels: Vec<&str> = [Level::Info, Level::Warn, Level::Alarm]
            .into_iter()
            .filter(|l| q.min_level.is_none_or(|m| *l >= m))
            .map(Level::as_str)
            .collect();
        let rows = sqlx::query(
            "SELECT id, at, kind, level, message FROM t_control_event
             WHERE (?1 IS NULL OR id < ?1)
               AND (?2 IS NULL OR kind = ?2)
               AND level IN (SELECT value FROM json_each(?3))
             ORDER BY id DESC LIMIT ?4",
        )
        .bind(q.before)
        .bind(q.kind.map(EventKind::as_str))
        .bind(serde_json::to_string(&levels)?)
        .bind(q.limit.clamp(1, 1000))
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(Event {
                    id: r.get("id"),
                    at: r.get("at"),
                    kind: EventKind::parse(r.get("kind"))?,
                    level: Level::parse(r.get("level"))?,
                    message: r.get("message"),
                })
            })
            .collect())
    }
}

#[derive(Debug, Clone, Default)]
pub struct EventQuery {
    pub before: Option<i64>,
    pub kind: Option<EventKind>,
    pub min_level: Option<Level>,
    pub limit: u32,
}
