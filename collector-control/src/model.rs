//! 站状态模型：一次采样得到的、已统一单位与符号的只读快照。

use std::time::SystemTime;

/// 单元健康状态。P1 由快照直接推导，不含锁存；锁存与恢复流程在保护层（P2）实现。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Online,
    /// 无数据、数据过期、通讯中断或关键点质量不可用。
    Offline,
    /// 设备故障点非 0。
    Faulted,
    /// 配置的点位在设备数据中找不到，通常是点表与映射不一致。
    Unbound,
}

impl Health {
    /// 发布到 `emu` 的状态码。
    pub fn code(self) -> u8 {
        match self {
            Self::Online => 0,
            Self::Offline => 1,
            Self::Faulted => 2,
            Self::Unbound => 3,
        }
    }
}

/// 值为 `None` 表示当前不可用（单元离线、点位缺失或质量不可用）。
#[derive(Debug, Clone)]
pub struct UnitState {
    pub id: String,
    pub device: String,
    pub health: Health,
    /// 非 Online 时的原因，供界面和日志使用。
    pub reason: Option<String>,
    pub sign_confirmed: bool,
    pub running: Option<bool>,
    pub p: Option<f64>,
    pub q: Option<f64>,
    pub soc: Option<f64>,
    pub p_max_dis: Option<f64>,
    pub p_max_chg: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct GridState {
    /// 并网点数据是否新鲜且可用。
    pub fresh: bool,
    pub reason: Option<String>,
    pub sign_confirmed: bool,
    pub p: Option<f64>,
    pub q: Option<f64>,
    pub freq: Option<f64>,
    pub voltage: Option<f64>,
}

/// 设备采集节奏统计，用于评估链路能否满足响应指标。
#[derive(Debug, Clone, PartialEq)]
pub struct LinkStat {
    pub device: String,
    /// 采集间隔的指数滑动平均，不足两次采集时为 None。
    pub mean_ms: Option<f64>,
    /// 观察到的最大采集间隔。
    pub max_ms: f64,
    pub samples: u64,
}

/// 实测类量（有功、无功、SOC）统计在线与故障单元，能力类量（可充、可放）只统计在线单元。
/// 没有可统计的单元时为 `None`，不用 0 冒充。求和类量要求每个被统计的单元都提供该值，
/// 否则为 `None`；平均类量只统计提供了值的单元。
#[derive(Debug, Clone, Default)]
pub struct Totals {
    pub units: u32,
    pub online: u32,
    pub faulted: u32,
    pub offline: u32,
    pub unbound: u32,
    pub p: Option<f64>,
    pub q: Option<f64>,
    /// SOC：所有单元都配置了 `e_rated_kwh` 时按额定能量加权，否则算术平均。
    pub soc: Option<f64>,
    pub p_max_dis: Option<f64>,
    pub p_max_chg: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct StationState {
    pub config_version: u32,
    pub at: SystemTime,
    pub units: Vec<UnitState>,
    pub grid: Option<GridState>,
    pub totals: Totals,
    /// 是否允许进入任何自动闭环；P1 尚无闭环，仅作为接入检查结果发布。
    pub auto_permitted: bool,
    /// 不允许自动的原因，空表示无阻碍。
    pub auto_blockers: Vec<String>,
    pub links: Vec<LinkStat>,
}

impl StationState {
    pub fn link(&self, device: &str) -> Option<&LinkStat> {
        self.links.iter().find(|l| l.device == device)
    }
}
