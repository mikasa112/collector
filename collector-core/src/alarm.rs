//! 告警同步：把各设备点位上配置的告警（按位告警、单点告警）同步到 `t_alarm`。
//!
//! - 新出现的告警插入一条"正在发生"记录，消失的告警把它那一条改为"已恢复"。
//! - 告警码：按位告警为 `点位 id × 16 + 位号`，单点告警为点位 id，与旧版 `collector-engine`
//!   一致，已有的历史记录可以继续对上。
//! - 重启时按实际状态对比：库里"正在发生"的记录先保留，等该设备第一次读到有效数据后再判断。
//!   仍然存在的告警不重复插入，已经消失的才标记为恢复。
//! - 通讯中断（点位质量为 `NoComm`/`Invalid`）时冻结该设备的判断：既不新增也不恢复，
//!   避免断线前的旧值被当成"告警仍在"，或者断线被当成"告警已消失"。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::center::DataCenter;
use crate::core::point::{COMM_STATUS_ID, DataPoint, WarnLevel};

/// 设备在数据中心里出现之前，重试订阅的间隔。
const SUBSCRIBE_RETRY: Duration = Duration::from_secs(1);
/// 写库失败后的重试间隔。
const DB_RETRY: Duration = Duration::from_secs(5);
/// 同一设备连续变化时的合并窗口，避免故障字抖动时逐次写库。
const DEBOUNCE: Duration = Duration::from_millis(200);

const STATUS_ACTIVE: u8 = 0;
const STATUS_RECOVERED: u8 = 1;
const CREATED_BY: &str = "system";

/// 一条命中的告警。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveAlarm {
    pub code: u32,
    pub name: Arc<str>,
    pub level: WarnLevel,
}

/// 设备是否已能确认"没有配置任何告警"：至少收到过一个业务点位，且其中没有任何
/// `bits` / `level` 定义。只有通讯状态点的快照不算（设备刚连上，还没采到业务数据）。
fn no_alarm_defined(points: &[DataPoint]) -> bool {
    let mut has_business = false;
    for p in points {
        if p.id == COMM_STATUS_ID {
            continue;
        }
        has_business = true;
        if p.bits.is_some() || p.level.is_some() {
            return false;
        }
    }
    has_business
}

/// 设备当前命中的告警集合。返回 `None` 表示数据不可信（未采到或通讯中断），本轮不做判断。
pub fn evaluate(points: &[DataPoint]) -> Option<HashMap<u32, ActiveAlarm>> {
    let business: Vec<&DataPoint> = points.iter().filter(|p| p.id != COMM_STATUS_ID).collect();
    if business.is_empty() || business.iter().any(|p| p.quality.is_bad()) {
        return None;
    }
    let mut out = HashMap::new();
    for p in business {
        if let Some(bits) = &p.bits
            && let Ok(v) = u32::try_from(&p.value)
        {
            for (i, bit) in bits.bits.iter().enumerate() {
                if bit.level != WarnLevel::None && (v >> i) & 1 == 1 {
                    let code = p.id * 16 + i as u32;
                    out.insert(
                        code,
                        ActiveAlarm {
                            code,
                            name: bit.zh.clone(),
                            level: bit.level,
                        },
                    );
                }
            }
        }
        if let Some(level) = p.active_alarm_level() {
            out.insert(
                p.id,
                ActiveAlarm {
                    code: p.id,
                    name: p.name.clone(),
                    level,
                },
            );
        }
    }
    Some(out)
}

/// 与库中"正在发生"的告警做差集，返回本次新增与恢复的条数。
pub async fn sync_device(
    pool: &SqlitePool,
    dev: &str,
    current: &HashMap<u32, ActiveAlarm>,
) -> Result<(usize, usize), sqlx::Error> {
    let active: HashSet<u32> = sqlx::query_scalar::<_, i64>(
        "SELECT alarm_code FROM t_alarm
         WHERE alarm_dev = ? AND alarm_status = ? AND deleted_at IS NULL",
    )
    .bind(dev)
    .bind(STATUS_ACTIVE)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|c| c as u32)
    .collect();

    // 按告警码排序，写入顺序（也就是历史记录的 id）稳定可复现。
    let mut raised: Vec<&ActiveAlarm> = current
        .values()
        .filter(|a| !active.contains(&a.code))
        .collect();
    raised.sort_by_key(|a| a.code);
    let mut cleared: Vec<u32> = active
        .iter()
        .copied()
        .filter(|c| !current.contains_key(c))
        .collect();
    cleared.sort_unstable();
    if raised.is_empty() && cleared.is_empty() {
        return Ok((0, 0));
    }

    let mut tx = pool.begin().await?;
    for a in &raised {
        sqlx::query(
            "INSERT INTO t_alarm (alarm_code, alarm_name, alarm_dev, alarm_level, alarm_status, created_by)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(a.code)
        .bind(a.name.as_ref())
        .bind(dev)
        .bind(a.level as u8)
        .bind(STATUS_ACTIVE)
        .bind(CREATED_BY)
        .execute(&mut *tx)
        .await?;
    }
    for code in &cleared {
        // 只改仍在发生的那一条，已恢复的历史记录保持原样（含恢复时间）。
        sqlx::query(
            "UPDATE t_alarm
             SET alarm_status = ?, updated_at = datetime('now', 'localtime')
             WHERE alarm_dev = ? AND alarm_code = ? AND alarm_status = ? AND deleted_at IS NULL",
        )
        .bind(STATUS_RECOVERED)
        .bind(dev)
        .bind(code)
        .bind(STATUS_ACTIVE)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    for a in &raised {
        warn!(
            "[{}] 告警发生: {} (码 {}, 等级 {:?})",
            dev, a.name, a.code, a.level
        );
    }
    if !cleared.is_empty() {
        info!("[{}] 告警恢复 {} 条: 码 {:?}", dev, cleared.len(), cleared);
    }
    Ok((raised.len(), cleared.len()))
}

/// 为每台设备启动一个同步任务，直到 `token` 取消。
pub async fn run(
    center: &'static DataCenter,
    pool: SqlitePool,
    devices: Vec<String>,
    token: CancellationToken,
) {
    let tasks: Vec<_> = devices
        .into_iter()
        .map(|dev| tokio::spawn(run_device(center, pool.clone(), dev, token.clone())))
        .collect();
    for t in tasks {
        let _ = t.await;
    }
}

async fn run_device(
    center: &'static DataCenter,
    pool: SqlitePool,
    dev: String,
    token: CancellationToken,
) {
    // 设备第一次 ingest 之前，数据中心里还没有它。
    let mut rx: watch::Receiver<Arc<[DataPoint]>> = loop {
        if let Some(rx) = center.subscribe(&dev) {
            break rx;
        }
        tokio::select! {
            _ = token.cancelled() => return,
            _ = tokio::time::sleep(SUBSCRIBE_RETRY) => {}
        }
    };
    let mut synced_once = false;
    loop {
        let snapshot = rx.borrow_and_update().clone();
        if no_alarm_defined(&snapshot) {
            debug!("[{}] 未配置告警点位, 不做告警同步", dev);
            // 任务应活到关闭；提前返回会被关闭管理器视为服务异常退出。
            token.cancelled().await;
            return;
        }
        if let Some(current) = evaluate(&snapshot) {
            match sync_device(&pool, &dev, &current).await {
                Ok((raised, cleared)) => {
                    if !synced_once {
                        synced_once = true;
                        info!(
                            "[{}] 告警状态已核对: 当前 {} 条, 新增 {}, 恢复 {}",
                            dev,
                            current.len(),
                            raised,
                            cleared
                        );
                    }
                }
                Err(err) => {
                    warn!(
                        "[{}] 告警写库失败, {}s 后重试: {}",
                        dev,
                        DB_RETRY.as_secs(),
                        err
                    );
                    // 不等变化通知，到点直接用最新快照重试。
                    tokio::select! {
                        _ = token.cancelled() => return,
                        _ = tokio::time::sleep(DB_RETRY) => continue,
                    }
                }
            }
        }
        tokio::select! {
            _ = token.cancelled() => return,
            changed = rx.changed() => {
                if changed.is_err() {
                    return;
                }
                // 合并短时间内的连续变化
                tokio::select! {
                    _ = token.cancelled() => return,
                    _ = tokio::time::sleep(DEBOUNCE) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::point::{Bit, Bits, PointMeta, Quality, Val};
    use sqlx::sqlite::SqlitePoolOptions;

    fn fault_word(id: u32, value: u16) -> DataPoint {
        let mut bits: [Bit; 16] = std::array::from_fn(|_| Bit::default());
        bits[0] = Bit::try_from("过流|overcurrent|2").unwrap();
        bits[1] = Bit::try_from("保留|reserved|0").unwrap();
        bits[3] = Bit::try_from("过温|overtemp|3").unwrap();
        let meta = PointMeta {
            bits: Some(Arc::new(Bits { bits })),
            ..PointMeta::new("faultW1", "故障字1")
        };
        DataPoint::new(id, Val::U16(value), Arc::new(meta))
    }

    fn estop(id: u32, on: bool) -> DataPoint {
        let meta = PointMeta {
            level: Some(WarnLevel::Critical),
            ..PointMeta::new("estop", "急停")
        };
        DataPoint::new(id, Val::U8(on as u8), Arc::new(meta))
    }

    async fn pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        crate::utils::database::apply_schema(&pool).await.unwrap();
        pool
    }

    async fn rows(pool: &SqlitePool) -> Vec<(i64, String, i64)> {
        sqlx::query_as("SELECT alarm_code, alarm_dev, alarm_status FROM t_alarm ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[test]
    fn evaluates_bits_and_single_point() {
        let points = [fault_word(10, 0b1011), estop(20, true)];
        let got = evaluate(&points).unwrap();
        let mut codes: Vec<u32> = got.keys().copied().collect();
        codes.sort();
        // bit0 → 160，bit1 是等级 0 的保留位不告警，bit3 → 163，单点 → 20
        assert_eq!(codes, [20, 160, 163]);
        assert_eq!(got[&163].level, WarnLevel::Critical);
        assert_eq!(&*got[&160].name, "过流");
    }

    #[test]
    fn alarm_definitions_need_business_points() {
        // 空快照、只有通讯状态点：还不能下结论
        assert!(!no_alarm_defined(&[]));
        assert!(!no_alarm_defined(&[DataPoint::comm_status(true)]));
        // 只有普通业务点位（无 bits/level）：确认没有告警定义
        assert!(no_alarm_defined(&[DataPoint::new(
            1,
            Val::U16(0),
            Arc::new(PointMeta::new("plain", "普通点"))
        )]));
        // 配置了告警定义：不能提前退出
        assert!(!no_alarm_defined(&[fault_word(10, 0)]));
        assert!(!no_alarm_defined(&[estop(20, false)]));
        // 与通讯状态点混在一起时同样要看到业务点位
        assert!(no_alarm_defined(&[
            DataPoint::comm_status(false),
            DataPoint::new(1, Val::U16(0), Arc::new(PointMeta::new("plain", "普通点")))
        ]));
    }

    #[test]
    fn untrusted_data_is_not_judged() {
        assert!(evaluate(&[]).is_none());
        // 只有通讯状态点：还没采到业务数据
        assert!(evaluate(&[DataPoint::comm_status(true)]).is_none());
        // 通讯中断：保留断线前的值，但不能据此判断
        let stale = fault_word(10, 0b1).with_quality(Quality::NoComm);
        assert!(evaluate(&[stale]).is_none());
        // 越限只是存疑，仍然判断
        let oor = fault_word(10, 0b1).with_quality(Quality::OutOfRange);
        assert_eq!(evaluate(&[oor]).unwrap().len(), 1);
    }

    #[tokio::test]
    async fn raise_then_recover_once() {
        let pool = pool().await;
        let on = evaluate(&[fault_word(10, 0b1)]).unwrap();
        assert_eq!(sync_device(&pool, "pcs", &on).await.unwrap(), (1, 0));
        // 状态不变：不重复插入
        assert_eq!(sync_device(&pool, "pcs", &on).await.unwrap(), (0, 0));
        let off = evaluate(&[fault_word(10, 0)]).unwrap();
        assert_eq!(sync_device(&pool, "pcs", &off).await.unwrap(), (0, 1));
        assert_eq!(rows(&pool).await, [(160, "pcs".into(), 1)]);
    }

    #[tokio::test]
    async fn recurrence_keeps_history_untouched() {
        let pool = pool().await;
        let on = evaluate(&[fault_word(10, 0b1)]).unwrap();
        let off = evaluate(&[fault_word(10, 0)]).unwrap();
        sync_device(&pool, "pcs", &on).await.unwrap();
        sync_device(&pool, "pcs", &off).await.unwrap();
        sqlx::query("UPDATE t_alarm SET updated_at = '2000-01-01 00:00:00'")
            .execute(&pool)
            .await
            .unwrap();
        // 再次发生、再次恢复：新开一条，第一条的恢复时间不能被改写
        sync_device(&pool, "pcs", &on).await.unwrap();
        sync_device(&pool, "pcs", &off).await.unwrap();
        let first: String =
            sqlx::query_scalar("SELECT updated_at FROM t_alarm ORDER BY id LIMIT 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(first, "2000-01-01 00:00:00");
        assert_eq!(rows(&pool).await.len(), 2);
    }

    #[tokio::test]
    async fn restart_reconciles_with_actual_state() {
        let pool = pool().await;
        // 重启前：码 160、163 正在发生
        let before = evaluate(&[fault_word(10, 0b1001)]).unwrap();
        sync_device(&pool, "pcs", &before).await.unwrap();
        // 重启后第一次读到：160 仍在，163 已消失，新出现单点告警 20
        let after = evaluate(&[fault_word(10, 0b1), estop(20, true)]).unwrap();
        assert_eq!(sync_device(&pool, "pcs", &after).await.unwrap(), (1, 1));
        let r = rows(&pool).await;
        assert_eq!(
            r,
            [
                (160, "pcs".into(), 0), // 仍在：沿用原记录，不重复插入
                (163, "pcs".into(), 1), // 已消失：恢复
                (20, "pcs".into(), 0),  // 新发生
            ]
        );
    }

    #[tokio::test]
    async fn devices_are_independent() {
        let pool = pool().await;
        let on = evaluate(&[fault_word(10, 0b1)]).unwrap();
        sync_device(&pool, "pcs", &on).await.unwrap();
        sync_device(&pool, "bcu", &on).await.unwrap();
        // bcu 恢复不影响 pcs
        sync_device(&pool, "bcu", &HashMap::new()).await.unwrap();
        assert_eq!(
            rows(&pool).await,
            [(160, "pcs".into(), 0), (160, "bcu".into(), 1)]
        );
    }
}
