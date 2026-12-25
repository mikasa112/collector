use collector_core::center::data_center;
use collector_core::core::point::{PointId, Val};
use salvo::{Depot, Request, handler};
use validator::Validate;

use crate::{
    core::{ApiResult, response::ObjResponse},
    services::data::DataService,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Validate)]
pub struct RequestDataParams {
    pub points: Vec<RequestDataParam>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Validate)]
pub struct RequestDataParam {
    #[validate(length(min = 1, message = "设备ID不能为空"))]
    pub dev_id: String,
    pub point_id: Option<PointId>,
    pub point_key: Option<String>,
    pub value: Val,
}

#[handler]
pub async fn set(
    req: &mut Request,
) -> ApiResult<ObjResponse<collector_core::command::BatchReceipt>> {
    let params = req.parse_json::<RequestDataParams>().await?;
    params.validate()?;
    let service = DataService::new()?;
    let commands = params
        .points
        .into_iter()
        .map(|p| {
            let point = match (p.point_id, p.point_key) {
                (Some(id), None) => collector_core::core::point::DownDataPoint::by_id(id, p.value),
                (None, Some(key)) if !key.trim().is_empty() => {
                    collector_core::core::point::DownDataPoint::by_key(key, p.value)
                }
                _ => {
                    return Err(crate::services::ServiceError::invalid_parameter(
                        "point_id 与 point_key 必须且只能提供一个",
                    ));
                }
            };
            Ok(collector_core::command::Command {
                device: p.dev_id,
                point,
            })
        })
        .collect::<Result<Vec<_>, crate::services::ServiceError>>()?;
    Ok(ObjResponse::ok(service.set(commands)?))
}

#[handler]
pub async fn list_devices(depot: &mut Depot) -> ApiResult<ObjResponse<Vec<String>>> {
    let management = crate::middleware::inject::management(depot)?;
    let mut devices = data_center().dev_ids();
    devices.extend(management.point_catalog.keys().cloned());
    devices.sort();
    devices.dedup();
    Ok(ObjResponse::ok(devices))
}

/// 已启用的运行时点表目录，不包含伪造的采集值。
#[handler]
pub async fn point_catalog(
    req: &mut Request,
    depot: &mut Depot,
) -> ApiResult<ObjResponse<Vec<crate::point_catalog::PointDefinition>>> {
    let dev = req
        .param::<String>("dev")
        .ok_or_else(|| crate::services::ServiceError::invalid_parameter("缺少设备 ID"))?;
    let management = crate::middleware::inject::management(depot)?;
    if dev == collector_control::EMU_DEVICE_ID
        && let Some(control) = &management.control
    {
        return Ok(ObjResponse::ok(crate::point_catalog::emu(
            &control.monitor_points(),
        )));
    }
    let definitions = management.point_catalog.get(&dev).cloned();
    if definitions.is_none() && !data_center().dev_ids().contains(&dev) {
        return Err(crate::services::ServiceError::not_found("设备不存在").into());
    }
    Ok(ObjResponse::ok(definitions.unwrap_or_default()))
}
