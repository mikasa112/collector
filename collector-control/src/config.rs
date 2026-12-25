//! 站级控制配置：单元（Unit）与并网点的点位映射、能力和限值。
//!
//! 内部统一单位：功率 kW / kvar，SOC %，频率 Hz，电压 V；设备点位与它的换算由
//! `Binding::scale` 与 `Binding::sign` 承担，控制层其余部分不再处理符号和量纲。

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

/// 控制层向 DataCenter 注册的虚拟设备 ID。
pub const EMU_DEVICE_ID: &str = "emu";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlConfig {
    /// 配置版本，原样发布到 `emu`，便于核对生效版本。
    pub version: u32,
    /// 采样与状态发布周期。
    #[serde(default = "default_sample_interval_ms")]
    pub sample_interval_ms: u64,
    /// 设备数据超过该时长未被采集即视为过期，可被单元/并网点单独覆盖。
    #[serde(default = "default_stale_after_ms")]
    pub stale_after_ms: u64,
    /// 下发设定值后的回读确认超时。
    #[serde(default = "default_confirm_timeout_ms")]
    pub confirm_timeout_ms: u64,
    /// 启停等长流程的执行超时。
    #[serde(default = "default_run_timeout_ms")]
    pub run_timeout_ms: u64,
    /// 安全清零持续超过该时间后下发停机（默认 5 分钟）。
    #[serde(default = "default_safe_zero_timeout_ms")]
    pub safe_zero_timeout_ms: u64,
    /// 并离网切换等待各单元到位的超时。
    #[serde(default = "default_grid_switch_timeout_ms")]
    pub grid_switch_timeout_ms: u64,
    /// 自动待机：单元分配为 0 持续该时长后才下发待机。
    #[serde(default = "default_standby_hold_ms")]
    pub standby_hold_ms: u64,
    /// 事件记录保留条数。
    #[serde(default = "default_event_retention")]
    pub event_retention: u32,
    /// 远程控制权下，给定超过该时间未刷新即视为失效。
    #[serde(default = "default_remote_setpoint_timeout_ms")]
    pub remote_setpoint_timeout_ms: u64,
    /// 优雅退出时的动作。
    #[serde(default)]
    pub exit_action: ExitAction,
    /// 回读确认的容差（kW / kvar）。
    #[serde(default = "default_confirm_tolerance_kw")]
    pub confirm_tolerance_kw: f64,
    /// SOC 下限（%），运行中可由 4105 修改。
    #[serde(default = "default_soc_min")]
    pub soc_min: f64,
    /// SOC 上限（%），运行中可由 4106 修改。
    #[serde(default = "default_soc_max")]
    pub soc_max: f64,
    #[serde(default)]
    pub pfr: PfrConfig,
    #[serde(default)]
    pub antireflux: AntirefluxConfig,
    #[serde(default)]
    pub peak_shaving: crate::planner::PeakShavingConfig,
    #[serde(default)]
    pub grid: Option<GridConfig>,
    /// 电池侧保护阈值（单体电压、温度）。
    #[serde(default)]
    pub protect: ProtectConfig,
    /// 运行中单元判为零功率的阈值（% 单元额定有功），用于工作状态的充/放/零功率区分。
    #[serde(default = "default_zero_power_pct")]
    pub zero_power_pct: f64,
    pub units: Vec<UnitConfig>,
}

/// 电池侧保护阈值。只对配置了 `bms` 且映射了相应点的单元生效；未配置的阈值不检查。
///
/// 越限后禁充或禁放，恢复需回到阈值以内再留出回差，避免在边界反复投退。
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProtectConfig {
    /// 单体最低电压（V）：最低单体电压 ≤ 该值时禁放。磷酸铁锂一般取 2.8。
    pub cell_v_min: Option<f64>,
    /// 单体最高电压（V）：最高单体电压 ≥ 该值时禁充。磷酸铁锂一般取 3.6。
    pub cell_v_max: Option<f64>,
    /// 电压恢复回差（V）。
    pub cell_v_hysteresis: f64,
    /// 单体最高温度（℃）：≥ 该值时禁充禁放。
    pub cell_t_max: Option<f64>,
    /// 允许充电的单体最低温度（℃）：最低单体温度 ≤ 该值时禁充。
    pub cell_t_min_chg: Option<f64>,
    /// 温度恢复回差（℃）。
    pub cell_t_hysteresis: f64,
}

impl Default for ProtectConfig {
    fn default() -> Self {
        Self {
            cell_v_min: None,
            cell_v_max: None,
            cell_v_hysteresis: 0.05,
            cell_t_max: None,
            cell_t_min_chg: None,
            cell_t_hysteresis: 2.0,
        }
    }
}

/// 一次调频参数。调频功率 ΔP = −(Δf ∓ 死区) / (额定频率 × 调差率) × 全站额定有功，限幅 ±上限。
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PfrConfig {
    pub f_nominal_hz: f64,
    /// 频率死区（Hz），偏差在死区内不动作。
    pub deadband_hz: f64,
    /// 调差率（%）。
    pub droop_pct: f64,
    /// 调频功率上限（% 全站额定有功）。
    pub limit_pct: f64,
}

impl Default for PfrConfig {
    fn default() -> Self {
        Self {
            f_nominal_hz: 50.0,
            deadband_hz: 0.03,
            droop_pct: 3.0,
            limit_pct: 10.0,
        }
    }
}

/// 防逆流参数。保守裕度 = 固定裕度 + 负荷变化率 × 并网点采集周期。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AntirefluxConfig {
    /// 固定裕度（kW），缺省为全站额定有功的 1%。
    pub margin_kw: Option<f64>,
    /// 负荷最大变化率（kW/s），缺省为全站额定有功的 5%/s。
    pub load_rate_kw_s: Option<f64>,
}

fn default_confirm_timeout_ms() -> u64 {
    3_000
}
fn default_run_timeout_ms() -> u64 {
    10_000
}
fn default_safe_zero_timeout_ms() -> u64 {
    300_000
}
fn default_remote_setpoint_timeout_ms() -> u64 {
    10_000
}
fn default_grid_switch_timeout_ms() -> u64 {
    30_000
}
fn default_standby_hold_ms() -> u64 {
    60_000
}
fn default_event_retention() -> u32 {
    10_000
}
fn default_confirm_tolerance_kw() -> f64 {
    0.5
}
fn default_zero_power_pct() -> f64 {
    1.0
}
fn default_soc_min() -> f64 {
    10.0
}
fn default_soc_max() -> f64 {
    90.0
}

/// 优雅退出时的动作：`stop` 清零确认后直接下发停机；`watchdog` 只清零，停机交给 PCS 通讯看门狗。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitAction {
    #[default]
    Stop,
    Watchdog,
}

fn default_sample_interval_ms() -> u64 {
    200
}
fn default_stale_after_ms() -> u64 {
    5_000
}

/// 并网点电表。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GridConfig {
    pub device: String,
    pub p: Binding,
    #[serde(default)]
    pub q: Option<Binding>,
    #[serde(default)]
    pub freq: Option<Binding>,
    #[serde(default)]
    pub voltage: Option<Binding>,
    /// 并网点功率正方向（向电网送电为正）是否已在接入时确认。
    #[serde(default)]
    pub sign_confirmed: bool,
    /// 并网点数据的过期时长，闭环关键量应比默认值更严。
    #[serde(default)]
    pub stale_after_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitKind {
    Pcs,
    EmuCabinet,
    #[default]
    Custom,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    pub p_ctrl: bool,
    pub q_ctrl: bool,
    pub charge: bool,
    pub discharge: bool,
    pub start_stop: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitConfig {
    /// 仅限字母、数字、下划线；用于生成 `emu` 点位的 key。
    pub id: String,
    #[serde(default)]
    pub kind: UnitKind,
    pub device: String,
    #[serde(default)]
    pub capabilities: Capabilities,
    pub points: UnitPoints,
    pub p_rated_kw: f64,
    /// 视在功率上限，P/Q 耦合分配（P2）使用。
    #[serde(default)]
    pub s_rated_kva: Option<f64>,
    /// 额定能量。所有单元都配置时，站 SOC/SOH 按它加权；否则取算术平均。
    #[serde(default)]
    pub e_rated_kwh: Option<f64>,
    /// 设备功率正方向（放电为正）是否已在接入时确认。
    #[serde(default)]
    pub sign_confirmed: bool,
    #[serde(default)]
    pub stale_after_ms: Option<u64>,
    /// 电池管理系统数据（可选）。PCS 与 BMS 有 CAN 通讯时可从 PCS 读，能直连 BMS 时
    /// 填 BMS 的设备 ID。
    #[serde(default)]
    pub bms: Option<BmsConfig>,
    /// 电池数据声明。`auto`（默认）要求至少配置 `points.soc` 或 `bms`，否则自动控制受阻；
    /// 现场确实没有电池数据（PCS 未接 BMS、程序也不接 BMS）时写 `none`。
    #[serde(default)]
    pub battery_data: BatteryData,
}

/// 电池数据声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryData {
    /// 应有 SOC 或 BMS 数据；两者都没有时判为漏配。
    #[default]
    Auto,
    /// 明确声明没有电池数据，正常运行，SOC/单体保护不生效。
    None,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BmsConfig {
    /// 读取 BMS 点的设备，缺省为单元自身设备（经 PCS 转发）。
    #[serde(default)]
    pub device: Option<String>,
    /// 直连 BMS 时的数据过期时长，缺省同站级 `stale_after_ms`。
    #[serde(default)]
    pub stale_after_ms: Option<u64>,
    #[serde(default)]
    pub points: BmsPoints,
}

impl BmsConfig {
    pub fn device<'a>(&'a self, unit: &'a UnitConfig) -> &'a str {
        self.device.as_deref().unwrap_or(&unit.device)
    }
}

/// 行业常见的 BMS 上送量，全部可选。功率 kW、电流 A、电压 V、电量 kWh、温度 ℃、SOC %。
/// 电流限值为正数表示允许的大小，与充放电方向无关。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BmsPoints {
    pub state: Option<Binding>,
    pub soc: Option<Binding>,
    pub chg_i_limit: Option<Binding>,
    pub dis_i_limit: Option<Binding>,
    pub chg_p_limit: Option<Binding>,
    pub dis_p_limit: Option<Binding>,
    pub chg_energy: Option<Binding>,
    pub dis_energy: Option<Binding>,
    pub v_total: Option<Binding>,
    pub i_total: Option<Binding>,
    pub cell_soc_max: Option<Binding>,
    pub cell_soc_min: Option<Binding>,
    pub cell_v_max: Option<Binding>,
    pub cell_v_min: Option<Binding>,
    pub cell_t_max: Option<Binding>,
    pub cell_t_min: Option<Binding>,
}

impl BmsPoints {
    pub fn all(&self) -> [(&'static str, &Option<Binding>); 16] {
        [
            ("state", &self.state),
            ("soc", &self.soc),
            ("chg_i_limit", &self.chg_i_limit),
            ("dis_i_limit", &self.dis_i_limit),
            ("chg_p_limit", &self.chg_p_limit),
            ("dis_p_limit", &self.dis_p_limit),
            ("chg_energy", &self.chg_energy),
            ("dis_energy", &self.dis_energy),
            ("v_total", &self.v_total),
            ("i_total", &self.i_total),
            ("cell_soc_max", &self.cell_soc_max),
            ("cell_soc_min", &self.cell_soc_min),
            ("cell_v_max", &self.cell_v_max),
            ("cell_v_min", &self.cell_v_min),
            ("cell_t_max", &self.cell_t_max),
            ("cell_t_min", &self.cell_t_min),
        ]
    }
}

/// 告警/故障等级：1 只告警；2 按 `block` 禁充、禁放或两者；3 禁充禁放并锁存（同设备故障，
/// 需故障复归）。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlarmBinding {
    /// 告警名称，用于事件与界面。
    pub name: String,
    pub key: String,
    /// 点所在设备，缺省为单元设备；BMS 直连时填 BMS 设备。
    #[serde(default)]
    pub device: Option<String>,
    /// 位掩码：原始值按整数与掩码相与非 0 即告警；缺省为值非 0 即告警。
    #[serde(default)]
    pub mask: Option<u32>,
    pub level: u8,
    /// 2 级必填；1 级不得填写；3 级恒为 `both`。
    #[serde(default)]
    pub block: Option<Block>,
}

impl AlarmBinding {
    pub fn device<'a>(&'a self, unit: &'a UnitConfig) -> &'a str {
        self.device.as_deref().unwrap_or(&unit.device)
    }

    /// 原始值是否表示告警。
    pub fn active(&self, raw: f64) -> bool {
        match self.mask {
            Some(m) => (raw as i64 as u32) & m != 0,
            None => raw != 0.0,
        }
    }

    /// 本告警要求的闭锁：(禁充, 禁放)。
    pub fn blocks(&self) -> (bool, bool) {
        match (self.level, self.block) {
            (3, _) => (true, true),
            (2, Some(Block::Charge)) => (true, false),
            (2, Some(Block::Discharge)) => (false, true),
            (2, Some(Block::Both)) => (true, true),
            _ => (false, false),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Block {
    Charge,
    Discharge,
    Both,
}

/// 逻辑点位到设备点位的映射。读点参与 P1 采样；写点（`*_set`、`*_cmd`）在 P1 只做结构校验。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UnitPoints {
    pub p_actual: Option<Binding>,
    pub q_actual: Option<Binding>,
    pub p_set: Option<Binding>,
    pub q_set: Option<Binding>,
    pub p_max_dis: Option<Binding>,
    pub p_max_chg: Option<Binding>,
    pub soc: Option<Binding>,
    /// SOH（%），可选；SOH 均衡与站 SOH 使用。
    pub soh: Option<Binding>,
    /// 非 0 表示设备故障。
    pub fault: Option<Binding>,
    /// 非 0 表示运行中，缺省则不上报运行状态。
    pub run_state: Option<Binding>,
    pub run_cmd: Option<Binding>,
    pub stop_cmd: Option<Binding>,
    /// 急停命令点（可选）；缺省时急停用 `stop_cmd`。
    pub estop_cmd: Option<Binding>,
    /// 故障复位命令点（可选）。
    pub reset_cmd: Option<Binding>,
    /// 待机命令点（可选，写 1）；配置了它、`run_cmd` 与 `run_state` 的单元才会被自动待机。
    pub standby_cmd: Option<Binding>,
    /// 并离网状态（读）。
    pub grid_mode: Option<ModeBinding>,
    /// 并离网命令（写）。
    pub grid_mode_cmd: Option<ModeBinding>,
    /// 分级告警/故障点。
    pub alarms: Vec<AlarmBinding>,
    /// 工作状态（读）：设备原始值到停机/待机/运行/故障的映射，用于 2001–2006 与偏移 9。
    pub work_state: Option<WorkStateBinding>,
    /// 交流电气量（读，全部可选）。频率 Hz、线电压 V、相电流 A、直流 V/A/kW（放电为正）。
    pub freq: Option<Binding>,
    pub v_ab: Option<Binding>,
    pub v_bc: Option<Binding>,
    pub v_ca: Option<Binding>,
    /// 相电压（对 N，V）。没有映射对应线电压时，由相电压推算线电压（假设相角互差 120°）。
    pub v_a: Option<Binding>,
    pub v_b: Option<Binding>,
    pub v_c: Option<Binding>,
    pub i_a: Option<Binding>,
    pub i_b: Option<Binding>,
    pub i_c: Option<Binding>,
    pub dc_v: Option<Binding>,
    pub dc_i: Option<Binding>,
    pub dc_p: Option<Binding>,
    /// 无功能力（kvar，正幅值）。
    pub q_max_cap: Option<Binding>,
    pub q_max_ind: Option<Binding>,
    /// 不平衡度（%）。
    pub grid_v_unbalance: Option<Binding>,
    pub out_v_unbalance: Option<Binding>,
    pub out_i_unbalance: Option<Binding>,
    /// 交流侧累计充、放电量计数器（kWh，单调不减）。
    pub e_chg_total: Option<Binding>,
    pub e_dis_total: Option<Binding>,
}

/// 工作状态映射：每类列出设备的原始值。未列出的值视为未知。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkStateBinding {
    pub key: String,
    pub stopped: Vec<f64>,
    pub standby: Vec<f64>,
    pub running: Vec<f64>,
    pub fault: Vec<f64>,
}

/// 设备工作状态分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkClass {
    Stopped,
    Standby,
    Running,
    Fault,
}

impl WorkStateBinding {
    pub fn classify(&self, raw: f64) -> Option<WorkClass> {
        [
            (&self.stopped, WorkClass::Stopped),
            (&self.standby, WorkClass::Standby),
            (&self.running, WorkClass::Running),
            (&self.fault, WorkClass::Fault),
        ]
        .into_iter()
        .find(|(vals, _)| vals.contains(&raw))
        .map(|(_, c)| c)
    }
}

/// 并离网状态/命令点：设备用哪个原始值表示并网、离网。缺省 0 并网、1 离网。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModeBinding {
    pub key: String,
    #[serde(default)]
    pub on_grid: f64,
    #[serde(default = "one")]
    pub off_grid: f64,
}

impl ModeBinding {
    /// 原始值 → 是否离网；不是两个约定值之一时为 None。
    pub fn decode(&self, raw: f64) -> Option<bool> {
        if raw == self.off_grid {
            Some(true)
        } else if raw == self.on_grid {
            Some(false)
        } else {
            None
        }
    }

    pub fn encode(&self, off_grid: bool) -> f64 {
        if off_grid {
            self.off_grid
        } else {
            self.on_grid
        }
    }
}

/// 设备点位 key 与内部量的换算：`内部值 = 原始值 × scale × sign`。
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "BindingRepr")]
pub struct Binding {
    pub key: String,
    pub scale: f64,
    pub sign: i8,
}

/// 允许 `"key"` 简写和 `{ "key": .., "scale": .., "sign": .. }` 两种写法。
#[derive(Deserialize)]
#[serde(untagged)]
enum BindingRepr {
    Key(String),
    Full(FullBinding),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FullBinding {
    key: String,
    #[serde(default = "one")]
    scale: f64,
    #[serde(default = "one_i8")]
    sign: i8,
}

fn one() -> f64 {
    1.0
}
fn one_i8() -> i8 {
    1
}

impl From<BindingRepr> for Binding {
    fn from(repr: BindingRepr) -> Self {
        match repr {
            BindingRepr::Key(key) => Self {
                key,
                scale: 1.0,
                sign: 1,
            },
            BindingRepr::Full(f) => Self {
                key: f.key,
                scale: f.scale,
                sign: f.sign,
            },
        }
    }
}

impl Binding {
    /// 设备点值 → 内部值。
    pub fn apply(&self, raw: f64) -> f64 {
        raw * self.scale * f64::from(self.sign)
    }

    /// 内部值 → 设备点值（[`Self::apply`] 的逆运算）。
    pub fn invert(&self, internal: f64) -> f64 {
        internal / (self.scale * f64::from(self.sign))
    }
}

/// 配置问题清单：一次报告全部错误，避免逐个修正逐个重启。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("读取控制配置 {path} 失败: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("解析控制配置失败: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("控制配置无效:\n  {}", .0.join("\n  "))]
    Invalid(Vec<String>),
}

impl ControlConfig {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Ok(serde_json::from_str(&raw)?)
    }

    /// `devices` 为项目中已配置的设备 ID。结构性错误全部收集后一并返回。
    pub fn validate(&self, devices: &HashSet<String>) -> Result<(), ConfigError> {
        let mut errors = Vec::new();
        if !(50..=5_000).contains(&self.sample_interval_ms) {
            errors.push("sample_interval_ms 必须在 50..=5000".into());
        }
        if self.stale_after_ms <= self.sample_interval_ms {
            errors.push("stale_after_ms 必须大于 sample_interval_ms".into());
        }
        if self.event_retention == 0 {
            errors.push("event_retention 必须大于 0".into());
        }
        for (name, value) in [
            ("grid_switch_timeout_ms", self.grid_switch_timeout_ms),
            ("standby_hold_ms", self.standby_hold_ms),
            ("confirm_timeout_ms", self.confirm_timeout_ms),
            ("run_timeout_ms", self.run_timeout_ms),
            ("safe_zero_timeout_ms", self.safe_zero_timeout_ms),
            (
                "remote_setpoint_timeout_ms",
                self.remote_setpoint_timeout_ms,
            ),
        ] {
            if value == 0 {
                errors.push(format!("{name} 必须大于 0"));
            }
        }
        let p = &self.pfr;
        if !(p.f_nominal_hz.is_finite() && p.f_nominal_hz > 0.0)
            || !(p.deadband_hz.is_finite() && p.deadband_hz >= 0.0)
            || !(p.droop_pct.is_finite() && p.droop_pct > 0.0)
            || !(p.limit_pct.is_finite() && (0.0..=100.0).contains(&p.limit_pct))
        {
            errors.push(
                "pfr: f_nominal_hz、droop_pct 必须为正，deadband_hz ≥ 0，limit_pct 在 0..=100"
                    .into(),
            );
        }
        let a = &self.antireflux;
        if a.margin_kw.is_some_and(|v| !(v.is_finite() && v >= 0.0))
            || a.load_rate_kw_s
                .is_some_and(|v| !(v.is_finite() && v >= 0.0))
        {
            errors.push("antireflux: margin_kw、load_rate_kw_s 必须是非负有限数".into());
        }
        if !(self.confirm_tolerance_kw.is_finite() && self.confirm_tolerance_kw > 0.0) {
            errors.push("confirm_tolerance_kw 必须是正的有限数".into());
        }
        if !(0.0..=100.0).contains(&self.soc_min)
            || !(0.0..=100.0).contains(&self.soc_max)
            || self.soc_min >= self.soc_max
        {
            errors.push("soc_min/soc_max 必须在 0..=100 且 soc_min < soc_max".into());
        }
        if self.units.is_empty() {
            errors.push("units 不能为空".into());
        }
        if !(self.zero_power_pct.is_finite() && (0.0..=100.0).contains(&self.zero_power_pct)) {
            errors.push("zero_power_pct 必须在 0..=100".into());
        }
        let pr = &self.protect;
        let bad = |v: Option<f64>| v.is_some_and(|v| !v.is_finite());
        if bad(pr.cell_v_min)
            || bad(pr.cell_v_max)
            || bad(pr.cell_t_max)
            || bad(pr.cell_t_min_chg)
            || pr.cell_v_min.is_some_and(|v| v <= 0.0)
            || pr.cell_v_max.is_some_and(|v| v <= 0.0)
        {
            errors.push("protect: 单体电压阈值必须是正的有限数，温度阈值必须是有限数".into());
        }
        if let (Some(lo), Some(hi)) = (pr.cell_v_min, pr.cell_v_max)
            && lo >= hi
        {
            errors.push("protect: cell_v_min 必须小于 cell_v_max".into());
        }
        if !(pr.cell_v_hysteresis.is_finite() && pr.cell_v_hysteresis >= 0.0)
            || !(pr.cell_t_hysteresis.is_finite() && pr.cell_t_hysteresis >= 0.0)
        {
            errors.push("protect: 回差必须是非负有限数".into());
        }
        if let Some(grid) = &self.grid {
            check_device(&mut errors, "grid", &grid.device, devices);
            check_stale(&mut errors, "grid", grid.stale_after_ms, self);
            check_binding(&mut errors, "grid.p", &grid.p);
            for (name, b) in [
                ("q", &grid.q),
                ("freq", &grid.freq),
                ("voltage", &grid.voltage),
            ] {
                if let Some(b) = b {
                    check_binding(&mut errors, &format!("grid.{name}"), b);
                }
            }
        }
        let mut ids = HashSet::new();
        for unit in &self.units {
            let ctx = format!("unit[{}]", unit.id);
            let valid_id = !unit.id.is_empty()
                && unit
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid_id {
                errors.push(format!("{ctx}: id 只能包含字母、数字、下划线且非空"));
            }
            if !ids.insert(unit.id.as_str()) {
                errors.push(format!("{ctx}: id 重复"));
            }
            check_device(&mut errors, &ctx, &unit.device, devices);
            check_stale(&mut errors, &ctx, unit.stale_after_ms, self);
            check_unit(&mut errors, &ctx, unit);
            if let Some(bms) = &unit.bms {
                let bctx = format!("{ctx}.bms");
                if let Some(d) = &bms.device {
                    check_device(&mut errors, &bctx, d, devices);
                }
                check_stale(&mut errors, &bctx, bms.stale_after_ms, self);
                for (name, b) in bms.points.all() {
                    if let Some(b) = b {
                        check_binding(&mut errors, &format!("{bctx}.points.{name}"), b);
                    }
                }
            }
            for (i, a) in unit.points.alarms.iter().enumerate() {
                let actx = format!("{ctx}.points.alarms[{i}]");
                if a.name.trim().is_empty() || a.key.trim().is_empty() {
                    errors.push(format!("{actx}: name、key 不能为空"));
                }
                if let Some(d) = &a.device {
                    check_device(&mut errors, &actx, d, devices);
                }
                match (a.level, a.block) {
                    (1, None) | (2, Some(_)) | (3, None | Some(Block::Both)) => {}
                    (1, Some(_)) => errors.push(format!("{actx}: 1 级只告警，不能设置 block")),
                    (2, None) => errors.push(format!("{actx}: 2 级必须设置 block")),
                    (3, _) => {
                        errors.push(format!("{actx}: 3 级恒为禁充禁放，block 只能省略或为 both"))
                    }
                    _ => errors.push(format!("{actx}: level 只能是 1、2、3")),
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::Invalid(errors))
        }
    }
}

fn check_device(errors: &mut Vec<String>, ctx: &str, device: &str, devices: &HashSet<String>) {
    if device == EMU_DEVICE_ID {
        errors.push(format!("{ctx}: 不能把 `{EMU_DEVICE_ID}` 自身作为被控设备"));
    } else if !devices.contains(device) {
        errors.push(format!("{ctx}: 设备 `{device}` 不在项目设备列表中"));
    }
}

fn check_stale(errors: &mut Vec<String>, ctx: &str, own: Option<u64>, cfg: &ControlConfig) {
    if let Some(ms) = own
        && ms <= cfg.sample_interval_ms
    {
        errors.push(format!("{ctx}: stale_after_ms 必须大于 sample_interval_ms"));
    }
}

fn check_binding(errors: &mut Vec<String>, ctx: &str, b: &Binding) {
    if b.key.trim().is_empty() {
        errors.push(format!("{ctx}: key 不能为空"));
    }
    if !b.scale.is_finite() || b.scale == 0.0 {
        errors.push(format!("{ctx}: scale 必须是非零有限数"));
    }
    if b.sign != 1 && b.sign != -1 {
        errors.push(format!("{ctx}: sign 只能是 1 或 -1"));
    }
}

fn check_unit(errors: &mut Vec<String>, ctx: &str, unit: &UnitConfig) {
    let caps = &unit.capabilities;
    let p = &unit.points;
    if !(unit.p_rated_kw.is_finite() && unit.p_rated_kw > 0.0) {
        errors.push(format!("{ctx}: p_rated_kw 必须是正的有限数"));
    }
    if unit
        .s_rated_kva
        .is_some_and(|s| !(s.is_finite() && s > 0.0))
    {
        errors.push(format!("{ctx}: s_rated_kva 必须是正的有限数"));
    }
    if unit
        .e_rated_kwh
        .is_some_and(|e| !(e.is_finite() && e > 0.0))
    {
        errors.push(format!("{ctx}: e_rated_kwh 必须是正的有限数"));
    }
    if !caps.charge && !caps.discharge {
        errors.push(format!("{ctx}: capabilities 至少要有 charge 或 discharge"));
    }
    // (逻辑点, 是否必需, 必需的原因)
    let rules = [
        ("p_actual", &p.p_actual, true, "所有单元"),
        ("fault", &p.fault, true, "所有单元"),
        ("p_set", &p.p_set, caps.p_ctrl, "p_ctrl"),
        ("q_actual", &p.q_actual, caps.q_ctrl, "q_ctrl"),
        ("q_set", &p.q_set, caps.q_ctrl, "q_ctrl"),
        ("run_cmd", &p.run_cmd, caps.start_stop, "start_stop"),
        ("stop_cmd", &p.stop_cmd, caps.start_stop, "start_stop"),
    ];
    for (name, binding, required, why) in rules {
        match binding {
            Some(b) => check_binding(errors, &format!("{ctx}.points.{name}"), b),
            None if required => errors.push(format!("{ctx}: 缺少 points.{name}（{why} 必需）")),
            None => {}
        }
    }
    for (name, binding) in [
        ("grid_mode", &p.grid_mode),
        ("grid_mode_cmd", &p.grid_mode_cmd),
    ] {
        if let Some(b) = binding {
            if b.key.trim().is_empty() {
                errors.push(format!("{ctx}.points.{name}: key 不能为空"));
            }
            if !(b.on_grid.is_finite() && b.off_grid.is_finite()) || b.on_grid == b.off_grid {
                errors.push(format!(
                    "{ctx}.points.{name}: on_grid 与 off_grid 必须是不同的有限数"
                ));
            }
        }
    }
    if unit.battery_data == BatteryData::None && (p.soc.is_some() || unit.bms.is_some()) {
        errors.push(format!(
            "{ctx}: 声明 battery_data 为 none，但配置了 points.soc 或 bms"
        ));
    }
    if let Some(w) = &p.work_state {
        let all: Vec<f64> = [&w.stopped, &w.standby, &w.running, &w.fault]
            .into_iter()
            .flatten()
            .copied()
            .collect();
        if w.key.trim().is_empty() {
            errors.push(format!("{ctx}.points.work_state: key 不能为空"));
        }
        if all.is_empty() || all.iter().any(|v| !v.is_finite()) {
            errors.push(format!(
                "{ctx}.points.work_state: 至少列出一个状态值，且必须是有限数"
            ));
        }
        let mut seen = all.clone();
        seen.sort_by(f64::total_cmp);
        seen.dedup();
        if seen.len() != all.len() {
            errors.push(format!(
                "{ctx}.points.work_state: 同一原始值不能归入多个状态"
            ));
        }
    }
    for (name, binding) in [
        ("p_max_dis", &p.p_max_dis),
        ("p_max_chg", &p.p_max_chg),
        ("freq", &p.freq),
        ("v_ab", &p.v_ab),
        ("v_bc", &p.v_bc),
        ("v_ca", &p.v_ca),
        ("v_a", &p.v_a),
        ("v_b", &p.v_b),
        ("v_c", &p.v_c),
        ("i_a", &p.i_a),
        ("i_b", &p.i_b),
        ("i_c", &p.i_c),
        ("dc_v", &p.dc_v),
        ("dc_i", &p.dc_i),
        ("dc_p", &p.dc_p),
        ("q_max_cap", &p.q_max_cap),
        ("q_max_ind", &p.q_max_ind),
        ("grid_v_unbalance", &p.grid_v_unbalance),
        ("out_v_unbalance", &p.out_v_unbalance),
        ("out_i_unbalance", &p.out_i_unbalance),
        ("e_chg_total", &p.e_chg_total),
        ("e_dis_total", &p.e_dis_total),
    ] {
        if let Some(b) = binding {
            check_binding(errors, &format!("{ctx}.points.{name}"), b);
        }
    }
    for (name, binding) in [
        ("soc", &p.soc),
        ("soh", &p.soh),
        ("run_state", &p.run_state),
        ("estop_cmd", &p.estop_cmd),
        ("reset_cmd", &p.reset_cmd),
        ("standby_cmd", &p.standby_cmd),
    ] {
        if let Some(b) = binding {
            check_binding(errors, &format!("{ctx}.points.{name}"), b);
        }
    }
}
