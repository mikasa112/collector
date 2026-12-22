use crate::middleware::inject::management;
use salvo::{Depot, Request, handler};
use serde::Deserialize;

use crate::{
    core::{
        ApiResult,
        response::{ListResponse, ObjResponse},
    },
    services::script::{ScriptEntry, ScriptService},
};

#[handler]
pub async fn list_scripts(depot: &Depot) -> ApiResult<ListResponse<ScriptEntry>> {
    let service = ScriptService::new(management(depot)?);
    let list = service.list_tree().await?;
    let len = list.len();
    Ok(ListResponse::ok(list, len))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScriptPathQuery {
    pub path: String,
}

#[handler]
pub async fn get_script(req: &mut Request, depot: &Depot) -> ApiResult<ObjResponse<String>> {
    let query = req.parse_queries::<ScriptPathQuery>()?;
    let service = ScriptService::new(management(depot)?);
    let content = service.read_file(&query.path).await?;
    Ok(ObjResponse::ok(content))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScriptContentParams {
    pub path: String,
    pub content: String,
    pub expected_content: Option<String>,
}

/// 保存已存在的脚本
#[handler]
pub async fn put_script(req: &mut Request, depot: &Depot) -> ApiResult<ObjResponse<()>> {
    let params = req.parse_json::<ScriptContentParams>().await?;
    let service = ScriptService::new(management(depot)?);
    service
        .save_file(
            &params.path,
            &params.content,
            params.expected_content.ok_or_else(|| {
                crate::services::ServiceError::invalid_parameter(
                    "缺少 expected_content，请先读取脚本",
                )
            })?,
        )
        .await?;
    Ok(ObjResponse::ok(()))
}

/// 新建脚本，目标已存在则报错
#[handler]
pub async fn post_script(req: &mut Request, depot: &Depot) -> ApiResult<ObjResponse<()>> {
    let params = req.parse_json::<ScriptContentParams>().await?;
    let service = ScriptService::new(management(depot)?);
    service.create_file(&params.path, &params.content).await?;
    Ok(ObjResponse::ok(()))
}

#[handler]
pub async fn delete_script(req: &mut Request, depot: &Depot) -> ApiResult<ObjResponse<()>> {
    let query = req.parse_queries::<ScriptPathQuery>()?;
    let service = ScriptService::new(management(depot)?);
    let expected = req
        .parse_json::<crate::handlers::system::ExpectedContent>()
        .await?;
    service
        .delete_file(&query.path, expected.expected_content)
        .await?;
    Ok(ObjResponse::ok(()))
}
