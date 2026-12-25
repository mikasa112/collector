//! 站级控制接口：电价表、计划曲线、站状态。
//!
//! 校验与存储都在控制模块里，这里只做 HTTP 转换。修改即时生效（运行时下个周期采用）。
//! 设备控制命令（给定、启停等）不在这里，统一经 `/v1/data/set` 写 `emu` 点位，
//! 以便与北向、Lua 共用同一套准入规则。

use collector_control::schedule::{PlanCurve, Tariff};
use collector_control::{ControlHandle, ScheduleError};
use salvo::{Depot, Request, handler};
use serde::Serialize;

use crate::{
    core::{
        ApiResult,
        response::{ListResponse, ObjResponse},
    },
    middleware::{auth::current_username, inject::management},
    services::ServiceError,
};

fn control(depot: &Depot) -> Result<ControlHandle, ServiceError> {
    management(depot)?
        .control
        .clone()
        .ok_or_else(|| ServiceError::Unavailable("站级控制未启用".into()))
}

impl From<ScheduleError> for ServiceError {
    fn from(e: ScheduleError) -> Self {
        match e {
            ScheduleError::Invalid(msg) => ServiceError::InvalidParameter(msg),
            ScheduleError::Store(collector_control::store::StoreError::NotFound(id)) => {
                ServiceError::NotFound(format!("曲线 {id} 不存在"))
            }
            ScheduleError::Store(e) => ServiceError::InternalError(e.to_string()),
        }
    }
}

#[handler]
pub async fn get_tariff(depot: &mut Depot) -> ApiResult<ObjResponse<Tariff>> {
    let handle = control(depot)?;
    Ok(ObjResponse::ok(handle.schedule().current().tariff.clone()))
}

#[handler]
pub async fn put_tariff(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<()>> {
    let tariff = req.parse_json::<Tariff>().await?;
    let handle = control(depot)?;
    handle
        .schedule()
        .set_tariff(tariff, current_username(depot).as_deref())
        .await
        .map_err(ServiceError::from)?;
    Ok(ObjResponse::ok(()))
}

#[handler]
pub async fn list_curves(depot: &mut Depot) -> ApiResult<ListResponse<PlanCurve>> {
    let handle = control(depot)?;
    let curves = handle.schedule().current().curves.clone();
    let n = curves.len();
    Ok(ListResponse::ok(curves, n))
}

#[derive(Serialize)]
pub struct Created {
    pub id: u32,
}

#[handler]
pub async fn create_curve(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<Created>> {
    let mut curve = req.parse_json::<PlanCurve>().await?;
    curve.id = 0;
    let handle = control(depot)?;
    let id = handle
        .schedule()
        .save_curve(curve, current_username(depot).as_deref())
        .await
        .map_err(ServiceError::from)?;
    Ok(ObjResponse::ok(Created { id }))
}

#[handler]
pub async fn update_curve(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<()>> {
    let id = curve_id(req)?;
    let mut curve = req.parse_json::<PlanCurve>().await?;
    curve.id = id;
    let handle = control(depot)?;
    handle
        .schedule()
        .save_curve(curve, current_username(depot).as_deref())
        .await
        .map_err(ServiceError::from)?;
    Ok(ObjResponse::ok(()))
}

#[handler]
pub async fn delete_curve(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<()>> {
    let id = curve_id(req)?;
    let handle = control(depot)?;
    handle
        .schedule()
        .delete_curve(id)
        .await
        .map_err(ServiceError::from)?;
    Ok(ObjResponse::ok(()))
}

fn curve_id(req: &Request) -> Result<u32, ServiceError> {
    req.param::<u32>("id")
        .filter(|id| *id > 0)
        .ok_or_else(|| ServiceError::InvalidParameter("曲线 id 无效".into()))
}

/// 站状态摘要：给界面用的结构化视图，与 `emu` 点位同源。
#[derive(Serialize)]
pub struct StatusView {
    pub ready: bool,
    pub authority: u8,
    pub mode: u8,
    pub run_state: u8,
    pub auto_strategy: u8,
    pub plan_source: u32,
    pub plan_p: Option<f64>,
    pub target_p: Option<f64>,
    pub target_q: Option<f64>,
    pub station_p: Option<f64>,
    pub station_q: Option<f64>,
    pub soc: Option<f64>,
    pub protect_latched: bool,
    pub protect_code: u32,
    pub estop_active: bool,
    pub safe_zero_active: bool,
    pub safe_zero_remaining_s: u32,
    /// None 未知，true 离网，false 并网。
    pub off_grid: Option<bool>,
    pub grid_mode_mismatch: bool,
    pub grid_switch_state: u8,
    pub standby_enable: bool,
    pub standby_units: u32,
    pub soc_min: f64,
    pub soc_max: f64,
    pub p_set: f64,
    pub q_set: f64,
    pub soc_balance_ctrl: u32,
    pub antireflux_enable: bool,
    pub pfr_enable: bool,
    pub agc_enable: bool,
    pub avc_enable: bool,
    pub cmd_last_id: u32,
    pub cmd_last_point: u32,
    pub cmd_last_status: u8,
    pub cmd_last_error: u32,
    pub config_version: u32,
    pub rated_p_kw: f64,
    /// 是否配置了关口电表。没有时防逆流、一次调频、需量控制不可用。
    pub has_grid_meter: bool,
    pub auto_permitted: bool,
    pub auto_blockers: Vec<String>,
    pub units: Vec<UnitView>,
}

#[derive(Serialize)]
pub struct UnitView {
    pub id: String,
    pub health: u8,
    pub reason: Option<String>,
    pub p: Option<f64>,
    pub soc: Option<f64>,
    pub p_alloc: Option<f64>,
    pub q: Option<f64>,
    pub q_alloc: Option<f64>,
    pub running: Option<bool>,
    pub off_grid: Option<bool>,
    /// 当前最高告警等级（0 无）与告警名称。
    pub alarm_level: u8,
    pub alarms: Vec<String>,
    pub chg_blocked: bool,
    pub dis_blocked: bool,
    pub block_reasons: Vec<String>,
    /// 配置了 BMS 时 BMS 数据是否可用；未配置为 None。
    pub bms_available: Option<bool>,
    pub cell_v_min: Option<f64>,
    pub cell_v_max: Option<f64>,
    pub cell_t_max: Option<f64>,
    /// 单元声明没有电池数据（battery_data: none）。
    pub no_battery_data: bool,
}

#[handler]
pub async fn status(depot: &mut Depot) -> ApiResult<ObjResponse<StatusView>> {
    let s = control(depot)?.state();
    let c = &s.control;
    Ok(ObjResponse::ok(StatusView {
        ready: c.ready,
        authority: c.authority.code(),
        mode: c.mode.code(),
        run_state: c.run_state.code(),
        auto_strategy: c.auto_strategy,
        plan_source: c.plan_source,
        plan_p: c.plan_p,
        target_p: c.target_p,
        target_q: c.target_q,
        station_p: s.totals.p,
        station_q: s.totals.q,
        soc: s.totals.soc,
        protect_latched: c.protect_latched,
        protect_code: c.protect_code,
        estop_active: c.estop_active,
        safe_zero_active: c.safe_zero_active,
        safe_zero_remaining_s: c.safe_zero_remaining_s,
        off_grid: c.off_grid,
        grid_mode_mismatch: c.grid_mode_mismatch,
        grid_switch_state: c.grid_switch_state.code(),
        standby_enable: c.standby_enable,
        standby_units: c.standby_units,
        soc_min: c.soc_min,
        soc_max: c.soc_max,
        p_set: c.p_set,
        q_set: c.q_set,
        soc_balance_ctrl: c.soc_balance_ctrl,
        antireflux_enable: c.antireflux_enable,
        pfr_enable: c.pfr_enable,
        agc_enable: c.agc_enable,
        avc_enable: c.avc_enable,
        cmd_last_id: c.cmd_last_id,
        cmd_last_point: c.cmd_last_point,
        cmd_last_status: c.cmd_last_status.code(),
        cmd_last_error: c.cmd_last_error,
        config_version: s.config_version,
        rated_p_kw: s.rated_p_kw,
        has_grid_meter: s.grid.is_some(),
        auto_permitted: s.auto_permitted,
        auto_blockers: s.auto_blockers.clone(),
        units: s
            .units
            .iter()
            .map(|u| UnitView {
                id: u.id.clone(),
                health: u.health.code(),
                reason: u.reason.clone(),
                p: u.p,
                soc: u.soc,
                p_alloc: u.p_alloc,
                q: u.q,
                q_alloc: u.q_alloc,
                running: u.running,
                off_grid: u.off_grid,
                alarm_level: u.alarm_level,
                alarms: u.alarms.clone(),
                chg_blocked: u.chg_blocked,
                dis_blocked: u.dis_blocked,
                block_reasons: u.block_reasons.clone(),
                bms_available: u.bms.as_ref().map(|b| b.available),
                cell_v_min: u.bms.as_ref().and_then(|b| b.cell_v_min),
                cell_v_max: u.bms.as_ref().and_then(|b| b.cell_v_max),
                cell_t_max: u.bms.as_ref().and_then(|b| b.cell_t_max),
                no_battery_data: u.no_battery_data,
            })
            .collect(),
    }))
}

/// 事件查询：`?before=<id>&kind=<command|mode|protect|run|unit|system>&min_level=<info|warn|alarm>&limit=<1-1000>`，
/// 按 id 倒序。下一页把本页最小 id 作为 `before`。
#[handler]
pub async fn list_events(
    req: &mut Request,
    depot: &mut Depot,
) -> ApiResult<ListResponse<collector_control::events::Event>> {
    use collector_control::events::{EventKind, Level};
    let handle = control(depot)?;
    let kind = match req.query::<String>("kind") {
        None => None,
        Some(k) => Some(
            EventKind::parse(&k)
                .ok_or_else(|| ServiceError::InvalidParameter(format!("未知事件类型 `{k}`")))?,
        ),
    };
    let min_level = match req.query::<String>("min_level") {
        None => None,
        Some(l) => Some(
            Level::parse(&l)
                .ok_or_else(|| ServiceError::InvalidParameter(format!("未知级别 `{l}`")))?,
        ),
    };
    let q = collector_control::store::EventQuery {
        before: req.query::<i64>("before"),
        kind,
        min_level,
        limit: req.query::<u32>("limit").unwrap_or(100),
    };
    let events = handle
        .events(&q)
        .await
        .map_err(|e| ServiceError::InternalError(e.to_string()))?;
    let n = events.len();
    Ok(ListResponse::ok(events, n))
}
