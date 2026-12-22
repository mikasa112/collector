use crate::models::electricity::PeriodType;
use validator::Validate;

#[derive(Debug, serde::Deserialize, Validate)]
pub struct UpdatePricesParams {
    #[validate(range(min = 0.0, max = 1000.0, message = "尖单价必须在0-1000之间"))]
    pub sharp: Option<f64>,
    #[validate(range(min = 0.0, max = 1000.0, message = "峰单价必须在0-1000之间"))]
    pub peak: Option<f64>,
    #[validate(range(min = 0.0, max = 1000.0, message = "平单价必须在0-1000之间"))]
    pub flat: Option<f64>,
    #[validate(range(min = 0.0, max = 1000.0, message = "谷单价必须在0-1000之间"))]
    pub valley: Option<f64>,
}

#[derive(Debug, serde::Deserialize)]
pub struct PeriodParams {
    pub start_time: String,
    pub end_time: String,
    pub period_type: PeriodType,
}

#[derive(Debug, serde::Deserialize)]
pub struct ReplacePeriodsParams {
    pub periods: Vec<PeriodParams>,
}
