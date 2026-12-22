use validator::Validate;

#[derive(Debug, serde::Deserialize, Validate)]
pub struct UpdateProjectInfoParams {
    #[validate(length(max = 64, message = "项目名称不能超过64个字符"))]
    pub name: Option<String>,
    #[validate(length(max = 64, message = "项目标题不能超过64个字符"))]
    pub title: Option<String>,
    #[validate(length(max = 32, message = "项目版本不能超过32个字符"))]
    pub version: Option<String>,
    #[validate(range(exclusive_min = 0.0, max = 10_000_000.0, message = "额定功率必须大于0"))]
    pub rated_power_kw: Option<f64>,
    #[validate(range(exclusive_min = 0.0, max = 10_000_000.0, message = "额定能量必须大于0"))]
    pub rated_energy_kwh: Option<f64>,
}
