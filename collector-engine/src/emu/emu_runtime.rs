use std::time::Duration;

use collector_core::{
    center::data_center,
    core::point::{DataPoint, DownDataPoint, Val},
    field::field_registry,
    runtime::{
        core::get_runtime,
        emu::{ControlSource, EmuPermission, OperationMode, RunMode},
    },
};

use crate::{
    DataDriven,
    emu::{
        CHARGE_SOC_LIMIT, CONTROL_SOURCE, DISCHARGE_SOC_LIMIT, GRID_MODE, HEALTH_STATUS,
        OPERATION_MODE, PERMISSION, RUN_MODE, planned_curve::planned_curve_point,
    },
    strategy::{Schedule, Strategy, StrategyError},
};

pub struct EmuRuntime {
    /// 是否启用 SOC 保护；关闭时不做 SOC 越限判断，许可恒为正常
    soc_protect: bool,
    /// 协调控制模式：许可由协调控制按成员汇总，这里不再用单个 SOC 判断，也不主动下发 0
    coordinator: bool,
    snapshot: super::coordinator::SharedSnapshot,
}

impl EmuRuntime {
    pub fn new(
        soc_protect: bool,
        coordinator: bool,
        snapshot: super::coordinator::SharedSnapshot,
    ) -> Self {
        Self {
            soc_protect,
            coordinator,
            snapshot,
        }
    }
}

#[async_trait::async_trait]
impl Strategy for EmuRuntime {
    fn name(&self) -> &str {
        "EMU运行时策略"
    }

    fn schedule(&self) -> Schedule {
        Schedule::Interval(Duration::from_secs(1))
    }

    async fn on_start(&mut self) -> Result<(), StrategyError> {
        let runtime = get_runtime().await?;
        //EMU启用后按控制源区分下发来源（本地：API；远程：北向/脚本引擎）
        runtime.emu_runtime.enable_dispatch_gate();
        Ok(())
    }

    async fn on_tick(&mut self) -> Result<(), StrategyError> {
        let center = data_center();
        let runtime = get_runtime().await?;
        if self.coordinator {
            let (s, per, h, grid) = {
                let snapshot = self.snapshot.lock();
                let ttl = Duration::from_millis(
                    collector_core::config::config_provider::config_provider()
                        .program()
                        .emu
                        .coordinator
                        .tick_ms
                        .max(1)
                        .saturating_mul(3)
                        .max(3000),
                );
                match snapshot.as_ref().filter(|s| s.at.elapsed() <= ttl) {
                    Some(s) => (s.operation, s.permission, s.health, s.grid),
                    None => (
                        OperationMode::Unknown,
                        EmuPermission::TotalStop,
                        collector_core::runtime::emu::HealthStatus::Alarm,
                        255,
                    ),
                }
            };
            let h = collector_core::runtime::emu::HealthStatus::try_from(
                (h as u8).max(runtime.emu_runtime.local_health() as u8),
            )
            .unwrap();
            runtime.emu_runtime.set_operation_mode(s);
            runtime.emu_runtime.set_permission(per);
            runtime.emu_runtime.set_health(h);
            let rm = if runtime.planned_curve.get_planned_curve_enable() {
                RunMode::PlanAuto
            } else {
                RunMode::TotalPower
            };
            runtime.emu_runtime.set_run_mode(rm);
            center.ingest(
                "emu",
                vec![
                    operation_mode(s as u8),
                    permission(per as u8),
                    health_status(h as u8),
                    grid_mode(grid),
                    charge_soc_limit(runtime.emu_runtime.soc_protect.charge_limit()),
                    discharge_soc_limit(runtime.emu_runtime.soc_protect.discharge_limit()),
                    run_mode(rm as u8),
                    control_source(
                        runtime
                            .emu_runtime
                            .control_source()
                            .unwrap_or(ControlSource::Local) as u8,
                    ),
                ],
            );
            return Ok(());
        }
        let state = field_registry().read("bcu_comm_status")?;
        let soc = field_registry()
            .read("soc")?
            .map(|it| it.value.as_f64().unwrap_or(0.0))
            .unwrap_or(0.0);
        //电流负充正放
        let bcu_current = field_registry()
            .read("bcu_current")?
            .map(|it| it.value.as_f64().unwrap_or(0.0))
            .unwrap_or(0.0);
        let state = state.map(|it| it.value.as_u32().unwrap_or(0)).unwrap_or(0);
        let s = match state {
            0 => OperationMode::Standby,
            1 => OperationMode::Discharging,
            2 => OperationMode::Charging,
            _ => OperationMode::Standby,
        };
        runtime.emu_runtime.set_operation_mode(s);
        let charge_limit = runtime.emu_runtime.soc_protect.charge_limit();
        let discharge_limit = runtime.emu_runtime.soc_protect.discharge_limit();
        let per = if !self.soc_protect {
            EmuPermission::Normal
        } else if soc >= charge_limit {
            if bcu_current < 0.0 {
                let _ = field_registry()
                    .dispatch("pcs_active_power", Val::F64(0.0))
                    .await;
                tracing::warn!("[EMU] 系统禁充, 修正有功功率为0")
            }
            EmuPermission::ChargeDisabled
        } else if soc <= discharge_limit {
            if bcu_current > 0.0 {
                let _ = field_registry()
                    .dispatch("pcs_active_power", Val::F64(0.0))
                    .await;
                tracing::warn!("[EMU] 系统禁放, 修正有功功率为0")
            }
            EmuPermission::DischargeDisabled
        } else {
            EmuPermission::Normal
        };
        runtime.emu_runtime.set_permission(per);
        let h = runtime.emu_runtime.local_health();
        runtime.emu_runtime.set_health(h);
        //运行模式与计划曲线使能双向联动，以使能（持久化）为准：开启即计划自动，关闭即总功率
        let rm = if runtime.planned_curve.get_planned_curve_enable() {
            RunMode::PlanAuto
        } else {
            RunMode::TotalPower
        };
        runtime.emu_runtime.set_run_mode(rm);
        let cs = runtime
            .emu_runtime
            .control_source()
            .unwrap_or(ControlSource::Local);
        //并离网状态由pcs并网状态(1007)与VF离网状态(1008)联合得出，任一读不到则不更新
        let flag = |key: &str| -> Result<Option<bool>, StrategyError> {
            Ok(field_registry()
                .read(key)?
                .and_then(|it| it.value.as_u32().ok())
                .map(|v| v != 0))
        };
        let grid_mode_point = match (flag("pcs_grid_connected")?, flag("pcs_off_grid")?) {
            (Some(on), Some(off)) => Some(grid_mode(match (on, off) {
                (false, false) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (true, true) => 3,
            })),
            _ => None,
        };
        center.ingest("emu", grid_mode_point.into_iter().collect::<Vec<_>>());
        center.ingest(
            "emu",
            vec![
                operation_mode(s as u8),
                permission(per as u8),
                health_status(h as u8),
                charge_soc_limit(charge_limit),
                discharge_soc_limit(discharge_limit),
                run_mode(rm as u8),
                control_source(cs as u8),
            ],
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl DataDriven for EmuRuntime {
    async fn down(&self, points: &[DownDataPoint]) -> Result<(), StrategyError> {
        let runtime = get_runtime().await?;
        let mut changed = false;
        for p in points.iter() {
            if CHARGE_SOC_LIMIT.matches(&p.point) {
                runtime
                    .emu_runtime
                    .soc_protect
                    .set_charge_limit(p.value.as_f64()?);
                tracing::info!("[EMU] 充电SOC限制修改为{}", p.value);
                changed = true;
            }
            if DISCHARGE_SOC_LIMIT.matches(&p.point) {
                runtime
                    .emu_runtime
                    .soc_protect
                    .set_discharge_limit(p.value.as_f64()?);
                tracing::info!("[EMU] 放电SOC限制修改为{}", p.value);
                changed = true;
            }
            if RUN_MODE.matches(&p.point) {
                let Ok(mode) = RunMode::try_from(p.value.as_u32()? as u8) else {
                    tracing::warn!("[EMU] 无效的运行模式取值: {}", p.value);
                    continue;
                };
                //切到计划自动即开启计划曲线使能，切到总功率即关闭，并持久化
                let enable = matches!(mode, RunMode::PlanAuto);
                if runtime.planned_curve.get_planned_curve_enable() != enable {
                    if let Err(err) = runtime.planned_curve.set_planned_curve_enable(enable).await {
                        tracing::error!("[EMU] 同步计划曲线使能失败: {}", err);
                        continue;
                    }
                    data_center().ingest("emu", vec![planned_curve_point(enable)]);
                }
                runtime.emu_runtime.set_run_mode(mode);
                tracing::info!("[EMU] 运行模式修改为{}", p.value);
            }
            if CONTROL_SOURCE.matches(&p.point) {
                let Ok(source) = ControlSource::try_from(p.value.as_u32()? as u8) else {
                    tracing::warn!("[EMU] 无效的控制源取值: {}", p.value);
                    continue;
                };
                runtime.emu_runtime.set_control_source(source);
                tracing::info!("[EMU] 控制源修改为{}", p.value);
            }
        }
        if changed && let Err(err) = runtime.emu_runtime.save().await {
            tracing::error!("[EMU] 保存SOC保护配置失败: {}", err);
        }
        Ok(())
    }
}
fn operation_mode(data: u8) -> DataPoint {
    DataPoint {
        id: OPERATION_MODE.id,
        key: OPERATION_MODE.key.into(),
        name: "EMU充放电状态".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: Some(operation_words()),
        unit: None,
        level: None,
    }
}

fn permission(data: u8) -> DataPoint {
    DataPoint {
        id: PERMISSION.id,
        key: PERMISSION.key.into(),
        name: "EMU充放电许可".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn health_status(data: u8) -> DataPoint {
    DataPoint {
        id: HEALTH_STATUS.id,
        key: HEALTH_STATUS.key.into(),
        name: "EMU告警故障状态".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn charge_soc_limit(data: f64) -> DataPoint {
    DataPoint {
        id: CHARGE_SOC_LIMIT.id,
        key: CHARGE_SOC_LIMIT.key.into(),
        name: "充电SOC限制".into(),
        value: Val::F64(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn run_mode(data: u8) -> DataPoint {
    DataPoint {
        id: RUN_MODE.id,
        key: RUN_MODE.key.into(),
        name: "EMU运行模式".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn control_source(data: u8) -> DataPoint {
    DataPoint {
        id: CONTROL_SOURCE.id,
        key: CONTROL_SOURCE.key.into(),
        name: "EMU控制源".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn discharge_soc_limit(data: f64) -> DataPoint {
    DataPoint {
        id: DISCHARGE_SOC_LIMIT.id,
        key: DISCHARGE_SOC_LIMIT.key.into(),
        name: "放电SOC限制".into(),
        value: Val::F64(data),
        translator: None,
        bits: None,
        words: None,
        unit: None,
        level: None,
    }
}

fn grid_mode(data: u8) -> DataPoint {
    DataPoint {
        id: GRID_MODE.id,
        key: GRID_MODE.key.into(),
        name: "并离网状态".into(),
        value: Val::U8(data),
        translator: None,
        bits: None,
        words: Some(grid_words()),
        unit: None,
        level: None,
    }
}

fn operation_words() -> std::sync::Arc<collector_core::core::point::Words> {
    static WORDS: std::sync::OnceLock<std::sync::Arc<collector_core::core::point::Words>> =
        std::sync::OnceLock::new();
    WORDS
        .get_or_init(|| {
            std::sync::Arc::new(
                collector_core::core::point::Words::try_from(
                    "0 静置|Standby\n1 充电|Charging\n2 放电|Discharging\n255 未知|Unknown",
                )
                .unwrap(),
            )
        })
        .clone()
}

fn grid_words() -> std::sync::Arc<collector_core::core::point::Words> {
    static WORDS: std::sync::OnceLock<std::sync::Arc<collector_core::core::point::Words>> =
        std::sync::OnceLock::new();
    WORDS.get_or_init(|| std::sync::Arc::new(collector_core::core::point::Words::try_from(
        "0 非并网非离网|Stopped\n1 并网|OnGrid\n2 离网|OffGrid\n3 状态冲突|Conflict\n255 未知|Unknown").unwrap())).clone()
}
