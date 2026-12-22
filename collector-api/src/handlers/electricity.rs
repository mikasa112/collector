use salvo::{Depot, Request, handler};
use validator::Validate;

use crate::{
    core::{
        ApiResult,
        response::{ListResponse, ObjResponse},
    },
    middleware::auth::current_username,
    models::electricity::ElectricityPeriod,
    services::electricity::{ElectricityService, PriceView},
};

/// 各类型单价(元/kWh)，只传需要修改的类型
use crate::application::electricity::*;

#[handler]
pub async fn list_prices(_req: &mut Request) -> ApiResult<ListResponse<PriceView>> {
    let service = ElectricityService::new()?;
    let result = service.prices().await?;
    let len = result.len();
    Ok(ListResponse::ok(result, len))
}

#[handler]
pub async fn update_prices(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<()>> {
    let params = req.parse_json::<UpdatePricesParams>().await?;
    params.validate()?;
    let service = ElectricityService::new()?;
    service
        .update_prices(params, current_username(depot))
        .await?;
    Ok(ObjResponse::ok(()))
}

#[handler]
pub async fn list_periods(_req: &mut Request) -> ApiResult<ListResponse<ElectricityPeriod>> {
    let service = ElectricityService::new()?;
    let result = service.periods().await?;
    let len = result.len();
    Ok(ListResponse::ok(result, len))
}

#[handler]
pub async fn replace_periods(req: &mut Request, depot: &mut Depot) -> ApiResult<ObjResponse<()>> {
    let params = req.parse_json::<ReplacePeriodsParams>().await?;
    let service = ElectricityService::new()?;
    service
        .replace_periods(params.periods, current_username(depot))
        .await?;
    Ok(ObjResponse::ok(()))
}
