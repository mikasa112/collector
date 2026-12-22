use crate::models::field_binding::PointKind;
use validator::Validate;

#[derive(Debug, serde::Deserialize, Validate)]
pub struct SetFieldBindingParams {
    #[validate(length(min = 1, message = "field_key不能为空"))]
    pub field_key: String,
    #[validate(length(min = 1, message = "dev_id不能为空"))]
    pub dev_id: String,
    pub point_kind: PointKind,
    #[validate(length(min = 1, message = "point_value不能为空"))]
    pub point_value: String,
}
