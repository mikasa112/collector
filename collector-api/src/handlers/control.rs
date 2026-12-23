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
            })
            .collect(),
    }))
}
