use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct AlarmListParams {
    pub page: Option<u32>,
    pub size: Option<u32>,
    /// 设备类型过滤，如 "pcs"/"bcu"/"tms"
    pub alarm_dev: Option<String>,
    /// 告警名称，模糊匹配
    pub alarm_name: Option<String>,
    /// 排序字段："created_at"（默认）或 "alarm_level"
    pub sort_by: Option<String>,
    /// 排序方向："asc" 或 "desc"（默认）
    pub order: Option<String>,
}
