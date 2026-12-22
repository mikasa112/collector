use salvo::{Request, handler};

use crate::{
    core::{ApiResult, response::ListResponse},
    models::alarm::Alarm,
    services::alarm::AlarmService,
};

use crate::application::alarm::*;

/// 分页查询告警历史，正在发生的（未恢复）告警始终排在前面
#[handler]
pub async fn list(req: &mut Request) -> ApiResult<ListResponse<Alarm>> {
    let params = req.parse_queries::<AlarmListParams>()?;
    let service = AlarmService::new()?;
    let (alarms, total) = service.list(&params).await?;
    Ok(ListResponse::ok(alarms, total))
}
