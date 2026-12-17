use std::time::Duration;

use chrono::{Datelike, Timelike};
use collector_core::{
    center::data_center,
    core::point::{DataPoint, DownDataPoint, Val},
    field::field_registry,
    runtime::{core::get_runtime, emu::RunMode, planned_curve::PlanSocConstraint},
};
use sqlx::{SqlitePool, prelude::FromRow};

use crate::{
    DataDriven,
    emu::{PLANNED_CURVE, dispatch_power},
    strategy::{Schedule, Strategy, StrategyError},
};

#[derive(FromRow)]
struct PlanCurveMaster {
    id: u32,
    curve_name: String,
    //生效起始时间
    valid_start_date: Option<String>,
    //生效结束时间
    valid_end_date: Option<String>,
    //生效星期掩码，如 "1,2,3,4,5" 表示周一至周五
    effective_weekdays: Option<String>,
}

#[derive(FromRow)]
struct PlanCurveDetail {
    // 0-95，对应00:00-23:45, 时间粒度15分钟
    time_index: u8,
    //功率
    power_value: f64,
    //SOC限制
    soc_limit: Option<f64>,
}

#[derive(thiserror::Error, Debug)]
enum PlannedCurveError {
    #[error("数据库错误: {0}")]
    SQLError(#[from] sqlx::Error),
}

pub struct PlannedCurve {
    pool: SqlitePool,
    // 最近一次下发的曲线、段截止时间、使能版本、功率与 SOC 限值，避免重复下发
    last: Option<(u32, i64, u64, u64, Option<u64>)>,
    /// 协调控制模式：功率下发给总有功设定，而不是单台 PCS
    coordinator: bool,
}

impl PlannedCurve {
    pub fn new(pool: SqlitePool, coordinator: bool) -> Self {
        Self {
            pool,
            last: None,
            coordinator,
        }
    }

    async fn active(&self) -> Result<Option<PlanCurveMaster>, PlannedCurveError> {
        let current_active = sqlx::query_as::<_, PlanCurveMaster>(
            "SELECT id, curve_name, valid_start_date, valid_end_date, effective_weekdays
            FROM t_plan_curve_master tpcm
            WHERE tpcm.status = 1
              AND tpcm.deleted_at is NULL
            ORDER BY tpcm.priority, tpcm.created_at",
        )
        .fetch_all(&self.pool)
        .await?;
        //生效日期/星期以本地日历日为准，而非 UTC，避免临近0点时的偏移
        let today = chrono::Local::now().date_naive();
        let weekday = today.weekday().number_from_monday() as u8;
        let plan = current_active.into_iter().find(|it| {
            let start_ok = it
                .valid_start_date
                .as_deref()
                .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .is_none_or(|d| d <= today);
            let end_ok = it
                .valid_end_date
                .as_deref()
                .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .is_none_or(|d| d >= today);
            let weekday_ok = it.effective_weekdays.as_deref().is_none_or(|mask| {
                mask.split(',')
                    .filter_map(|s| s.trim().parse::<u8>().ok())
                    .any(|d| d == weekday)
            });
            start_ok && end_ok && weekday_ok
        });
        Ok(plan)
    }

    /// 查询计划曲线详情（含功率为0的时段，用于主动清零）
    async fn active_details(&self, id: u32) -> Result<Vec<PlanCurveDetail>, PlannedCurveError> {
        let details = sqlx::query_as::<_, PlanCurveDetail>(
            "SELECT time_index,
                    CAST(power_value AS REAL) AS power_value,
                    CAST(soc_limit AS REAL) AS soc_limit
            FROM t_plan_curve_detail tpcd
            WHERE tpcd.curve_id = ?
              AND tpcd.deleted_at is NULL
            ORDER BY tpcd.time_index",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        Ok(details)
    }

    /// 仅在使能且运行模式为计划自动时才执行曲线；
    /// 其余模式清空去重记录，保证重新切回计划自动时当前时段会重新下发
    async fn run(&mut self, enable: bool) -> Result<(), StrategyError> {
        let runtime = get_runtime().await?;
        let plan_auto = matches!(runtime.emu_runtime.run_mode(), Ok(RunMode::PlanAuto));
        if enable && plan_auto {
            self.apply().await;
        } else {
            runtime.planned_curve.set_soc_constraint(None);
            self.last = None;
        }
        Ok(())
    }

    /// 当前无有效曲线时，停止旧计划目标并清除段约束。
    async fn clear_segment(&mut self) {
        if let Ok(runtime) = get_runtime().await {
            // 段结束先停止旧计划功率，再释放约束，避免继续运行旧目标。
            if self.coordinator && self.last.is_some() {
                if let Err(err) = dispatch_power(true, 0.0).await {
                    tracing::warn!("[计划曲线] 清零失败: {err}");
                    return;
                }
            }
            runtime.planned_curve.set_soc_constraint(None);
            self.last = None;
        }
    }

    async fn apply(&mut self) {
        let Ok(active) = self.active().await else {
            tracing::debug!("[计划曲线] 查询生效曲线失败");
            return;
        };
        let Some(active) = active else {
            self.clear_segment().await;
            tracing::debug!("[计划曲线] 暂无生效曲线");
            return;
        };
        let Ok(details) = self.active_details(active.id).await else {
            tracing::debug!("[计划曲线] 查询曲线明细失败");
            return;
        };
        let now = chrono::Local::now();
        let time_index = (now.hour() * 4 + now.minute() / 15) as u8;
        let Some(detail) = details.iter().find(|d| d.time_index == time_index) else {
            self.clear_segment().await;
            return;
        };
        let Ok(runtime) = get_runtime().await else {
            return;
        };
        let expires_at =
            now.timestamp() + (15 * 60 - (now.minute() % 15 * 60 + now.second())) as i64;
        let revision = runtime.planned_curve.revision();
        if self.coordinator {
            runtime
                .planned_curve
                .set_segment_deadline(expires_at, revision);
            runtime.planned_curve.set_soc_constraint(
                detail
                    .soc_limit
                    .map(|limit| PlanSocConstraint {
                        charging: detail.power_value > 0.0,
                        limit,
                        expires_at,
                        revision,
                    })
                    .filter(|_| detail.power_value != 0.0),
            );
        }
        let key = (
            active.id,
            expires_at,
            revision,
            detail.power_value.to_bits(),
            detail.soc_limit.map(f64::to_bits),
        );
        if self.last == Some(key) {
            return;
        }
        if !self.coordinator
            && let Some(limit) = detail.soc_limit
            && let Some(current_soc) = field_registry().read("soc").ok().flatten()
        {
            let soc = f64::try_from(current_soc.value);
            if let Ok(soc) = soc {
                //EMU 口径下：充电时SOC达到上限、放电时SOC达到下限，均改为下发功率0
                let reach_limit = if detail.power_value > 0.0 {
                    soc >= limit
                } else if detail.power_value < 0.0 {
                    soc <= limit
                } else {
                    false
                };
                if reach_limit {
                    if let Err(e) = dispatch_power(self.coordinator, 0.0).await {
                        tracing::error!("[计划曲线] 下发功率失败: {}", e);
                        return;
                    }
                    tracing::info!(
                        "[计划曲线] 曲线「{}」第{}段 当前SOC {}% 达到限制 {}%，下发功率0kW",
                        active.curve_name,
                        time_index,
                        soc,
                        limit
                    );
                    return;
                }
            }
        }
        if let Err(e) = dispatch_power(self.coordinator, detail.power_value).await {
            tracing::error!("[计划曲线] 下发功率失败: {}", e);
            return;
        }
        tracing::info!(
            "[计划曲线] 曲线「{}」第{}段 下发有功功率 {}kW",
            active.curve_name,
            time_index,
            detail.power_value
        );
        self.last = Some(key);
    }

    fn point(&self, enable: bool) -> DataPoint {
        planned_curve_point(enable)
    }
}

/// 计划曲线使能点位，供本策略与运行模式联动（切到计划自动时自动使能）共用
pub(crate) fn planned_curve_point(enable: bool) -> DataPoint {
    DataPoint {
        id: PLANNED_CURVE.id,
        key: PLANNED_CURVE.key.into(),
        name: "计划曲线使能".into(),
        value: Val::U8(enable as u8),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

#[async_trait::async_trait]
impl Strategy for PlannedCurve {
    fn name(&self) -> &str {
        "计划曲线"
    }

    fn schedule(&self) -> Schedule {
        Schedule::Interval(if self.coordinator {
            Duration::from_secs(1)
        } else {
            Duration::from_mins(1)
        })
    }

    async fn on_start(&mut self) -> Result<(), StrategyError> {
        let runtime = get_runtime().await?;
        let enable = runtime.planned_curve.get_planned_curve_enable();
        data_center().ingest("emu", vec![self.point(enable)]);
        self.run(enable).await?;
        data_center().ingest("emu", vec![self.point(enable)]);
        Ok(())
    }

    async fn on_tick(&mut self) -> Result<(), StrategyError> {
        let runtime = get_runtime().await?;
        let enable = runtime.planned_curve.get_planned_curve_enable();
        data_center().ingest("emu", vec![self.point(enable)]);
        self.run(enable).await
    }
}

#[async_trait::async_trait]
impl DataDriven for PlannedCurve {
    async fn down(&self, points: &[DownDataPoint]) -> Result<(), StrategyError> {
        for p in points.iter() {
            if PLANNED_CURVE.matches(&p.point) {
                let runtime = get_runtime().await?;
                data_center().ingest("emu", vec![self.point(p.value.as_bool()?)]);
                runtime
                    .planned_curve
                    .set_planned_curve_enable(p.value.as_bool()?)
                    .await?;
                //运行模式联动：开启使能即计划自动，关闭使能即总功率
                runtime.emu_runtime.set_run_mode(if p.value.as_bool()? {
                    RunMode::PlanAuto
                } else {
                    RunMode::TotalPower
                });
                let text = if p.value.as_bool()? {
                    "开启"
                } else {
                    "关闭"
                };
                tracing::info!("[计划曲线] 计划曲线功能{}", text)
            }
        }
        Ok(())
    }
}
