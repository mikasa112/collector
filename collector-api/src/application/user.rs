use validator::Validate;

#[derive(Debug, Clone, serde::Deserialize, Validate)]
pub struct LoginParams {
    #[validate(length(min = 1, message = "UserName不能为空"))]
    pub username: String,
    #[validate(length(min = 1, message = "Password不能为空"))]
    pub password: String,
}

#[derive(Debug, Clone, serde::Deserialize, Validate)]
pub struct CreateUserParams {
    pub name: Option<String>,
    #[validate(length(min = 1, message = "Username不能为空"))]
    pub username: String,
    #[validate(length(min = 1, message = "Password不能为空"))]
    pub password: String,
    #[validate(length(min = 1, message = "Role不能为空"))]
    pub role: String,
}

#[derive(Debug, Clone, serde::Deserialize, Validate)]
pub struct UpdateUserParams {
    pub name: Option<String>,
    #[validate(length(min = 6, message = "Password长度不能少于6位"))]
    pub password: Option<String>,
    pub role: Option<String>,
}
