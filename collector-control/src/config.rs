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
    #[serde(default)]
    pub grid: Option<GridConfig>,
    pub units: Vec<UnitConfig>,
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
    /// 非 0 表示设备故障。
    pub fault: Option<Binding>,
    /// 非 0 表示运行中，缺省则不上报运行状态。
    pub run_state: Option<Binding>,
    pub run_cmd: Option<Binding>,
    pub stop_cmd: Option<Binding>,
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
    pub fn apply(&self, raw: f64) -> f64 {
        raw * self.scale * f64::from(self.sign)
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
        if self.units.is_empty() {
            errors.push("units 不能为空".into());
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
        ("p_max_dis", &p.p_max_dis, caps.discharge, "discharge"),
        ("p_max_chg", &p.p_max_chg, caps.charge, "charge"),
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
    for (name, binding) in [("soc", &p.soc), ("run_state", &p.run_state)] {
        if let Some(b) = binding {
            check_binding(errors, &format!("{ctx}.points.{name}"), b);
        }
    }
}
