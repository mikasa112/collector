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
    pub soh: Option<f64>,
    /// 并离网状态：Some(true) 离网；未配置或值不可识别时为 None。
    pub off_grid: Option<bool>,
    pub p_max_dis: Option<f64>,
    pub p_max_chg: Option<f64>,
    /// 本周期分配给该单元的有功设定（kW），不可控/离线时为 0。
    pub p_alloc: Option<f64>,
    /// 本周期分配给该单元的无功设定（kvar）。
    pub q_alloc: Option<f64>,
    /// BMS 数据；未配置 `bms` 时为 None。
    pub bms: Option<BmsState>,
    /// 当前生效的最高告警等级：0 无，1–3 见 `AlarmBinding`。
    pub alarm_level: u8,
    /// 当前生效的告警名称。
    pub alarms: Vec<String>,
    /// 由告警等级、单体电压/温度得出的禁充、禁放（控制器填写）。
    pub chg_blocked: bool,
    pub dis_blocked: bool,
    /// 禁充/禁放的原因。
    pub block_reasons: Vec<String>,
    /// 单元声明没有电池数据（`battery_data: none`）。
    pub no_battery_data: bool,
    /// 工作状态分类（配置了 `work_state` 且值可识别时）。
    pub work_class: Option<crate::config::WorkClass>,
    /// 是否配置了 `work_state`。配置了但值无法识别时工作状态为未知，不退回运行状态点。
    pub work_mapped: bool,
    /// 交流/直流电气量、无功能力、不平衡度、电量计数器（未映射或不可用为 None）。
    pub elec: UnitElec,
}

/// 单元电气量（内部单位，符号见 §2.1）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitElec {
    pub freq: Option<f64>,
    pub v_ab: Option<f64>,
    pub v_bc: Option<f64>,
    pub v_ca: Option<f64>,
    pub i_a: Option<f64>,
    pub i_b: Option<f64>,
    pub i_c: Option<f64>,
    pub dc_v: Option<f64>,
    pub dc_i: Option<f64>,
    pub dc_p: Option<f64>,
    pub q_max_cap: Option<f64>,
    pub q_max_ind: Option<f64>,
    pub grid_v_unbalance: Option<f64>,
    pub out_v_unbalance: Option<f64>,
    pub out_i_unbalance: Option<f64>,
    pub e_chg_total: Option<f64>,
    pub e_dis_total: Option<f64>,
}

/// 单元工作状态（偏移 9）：0 停机 / 1 待机 / 2 充电 / 3 放电 / 4 运行零功率 / 5 故障。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitWork {
    Stopped = 0,
    Standby = 1,
    Charging = 2,
    Discharging = 3,
    ZeroPower = 4,
    Fault = 5,
}

impl UnitWork {
    pub fn code(self) -> u8 {
        self as u8
    }
}

/// BMS 上送量（内部单位）。`available = false` 时 BMS 数据不可用，其余字段均为 None。
#[derive(Debug, Clone, Default)]
pub struct BmsState {
    pub available: bool,
    pub reason: Option<String>,
    pub state: Option<f64>,
    pub soc: Option<f64>,
    pub chg_i_limit: Option<f64>,
    pub dis_i_limit: Option<f64>,
    pub chg_p_limit: Option<f64>,
    pub dis_p_limit: Option<f64>,
    pub chg_energy: Option<f64>,
    pub dis_energy: Option<f64>,
    pub v_total: Option<f64>,
    pub i_total: Option<f64>,
    pub cell_soc_max: Option<f64>,
    pub cell_soc_min: Option<f64>,
    pub cell_v_max: Option<f64>,
    pub cell_v_min: Option<f64>,
    pub cell_t_max: Option<f64>,
    pub cell_t_min: Option<f64>,
}

impl BmsState {
    /// 映射点全为 0：PCS 与 BMS 断开通讯后常把 BMS 点全报 0，不能当成“单体欠压 0 V”。
    ///
    /// 判定：映射了电压类点（总电压、单体最高/最低电压）时，这些点全为 0；没有映射电压类点时，
    /// 映射了充/放限值类点（电流、功率）且全为 0。温度、工作状态、SOC 可能合法为 0，不参与判定。
    pub fn all_zero(&self) -> bool {
        let volt = [self.v_total, self.cell_v_max, self.cell_v_min];
        let volt_mapped: Vec<f64> = volt.into_iter().flatten().collect();
        if !volt_mapped.is_empty() {
            return volt_mapped.iter().all(|v| *v == 0.0);
        }
        let limit = [
            self.chg_i_limit,
            self.dis_i_limit,
            self.chg_p_limit,
            self.dis_p_limit,
        ];
        let limit_mapped: Vec<f64> = limit.into_iter().flatten().collect();
        !limit_mapped.is_empty() && limit_mapped.iter().all(|v| *v == 0.0)
    }

    /// BMS 允许的充、放电功率（kW）：优先用功率限值，没有时用 电流限值 × 总电压。
    pub fn p_limits(&self) -> (Option<f64>, Option<f64>) {
        let from_i = |i: Option<f64>| Some(i?.abs() * self.v_total?.abs() / 1000.0);
        (
            self.chg_p_limit
                .map(f64::abs)
                .or_else(|| from_i(self.chg_i_limit)),
            self.dis_p_limit
                .map(f64::abs)
                .or_else(|| from_i(self.dis_i_limit)),
        )
    }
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
    /// SOH：加权规则同 SOC。
    pub soh: Option<f64>,
    pub p_max_dis: Option<f64>,
    pub p_max_chg: Option<f64>,
    /// 站电气量汇总（1001–1010、1203–1204、1401–1403）。
    pub elec: StationElec,
    /// 工作状态遥信 2001–2006；没有可统计的单元时为 None。
    pub work: Option<WorkFlags>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StationElec {
    pub freq: Option<f64>,
    pub v_ab: Option<f64>,
    pub v_bc: Option<f64>,
    pub v_ca: Option<f64>,
    pub i_a: Option<f64>,
    pub i_b: Option<f64>,
    pub i_c: Option<f64>,
    pub dc_v: Option<f64>,
    pub dc_i: Option<f64>,
    pub dc_p: Option<f64>,
    pub q_max_cap: Option<f64>,
    pub q_max_ind: Option<f64>,
    pub grid_v_unbalance: Option<f64>,
    pub out_v_unbalance: Option<f64>,
    pub out_i_unbalance: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkFlags {
    pub stopped: bool,
    pub standby: bool,
    pub charging: bool,
    pub discharging: bool,
    pub fault: bool,
    pub zero_power: bool,
}

/// 站电量累加器的输出（1101–1104）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EnergyTotals {
    pub chg_day: Option<f64>,
    pub dis_day: Option<f64>,
    pub chg_total: Option<f64>,
    pub dis_total: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct StationState {
    pub config_version: u32,
    /// 全部单元额定有功之和（kW），用于给定的取值范围检查。
    pub rated_p_kw: f64,
    pub at: SystemTime,
    pub units: Vec<UnitState>,
    pub grid: Option<GridState>,
    pub totals: Totals,
    /// 是否允许进入任何自动闭环；P1 尚无闭环，仅作为接入检查结果发布。
    pub auto_permitted: bool,
    /// 不允许自动的原因，空表示无阻碍。
    pub auto_blockers: Vec<String>,
    pub links: Vec<LinkStat>,
    /// 站电量（1101–1104），由运行时的电量累加器填写。
    pub energy: EnergyTotals,
    /// 控制状态：设定值、保护、执行器、安全清零等（P2 起由控制运行时填充）。
    pub control: ControlState,
}

impl StationState {
    /// 尚未采样时的占位状态（控制层未就绪）。
    pub fn placeholder() -> Self {
        Self {
            config_version: 0,
            rated_p_kw: 0.0,
            at: SystemTime::now(),
            units: Vec::new(),
            grid: None,
            totals: Totals::default(),
            auto_permitted: false,
            auto_blockers: Vec::new(),
            links: Vec::new(),
            energy: EnergyTotals::default(),
            control: ControlState::default(),
        }
    }

    pub fn link(&self, device: &str) -> Option<&LinkStat> {
        self.links.iter().find(|l| l.device == device)
    }
}

/// 把写入值解析为整数枚举码：必须是 `0..=max` 的整数。
pub fn enum_code(v: f64, max: u8) -> Option<u8> {
    (v.is_finite() && v.fract() == 0.0 && (0.0..=f64::from(max)).contains(&v)).then_some(v as u8)
}

/// 控制权：0 就地、1 远程。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Authority {
    #[default]
    Local,
    Remote,
}

impl Authority {
    pub fn code(self) -> u8 {
        match self {
            Self::Local => 0,
            Self::Remote => 1,
        }
    }

    pub fn from_f64(v: f64) -> Option<Self> {
        Some(match enum_code(v, 1)? {
            0 => Self::Local,
            _ => Self::Remote,
        })
    }
}

/// 控制模式：0 手动、1 自动（自动策略在 P5 实现，当前自动模式下目标为 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlMode {
    #[default]
    Manual,
    Auto,
}

impl ControlMode {
    pub fn code(self) -> u8 {
        match self {
            Self::Manual => 0,
            Self::Auto => 1,
        }
    }

    pub fn from_f64(v: f64) -> Option<Self> {
        Some(match enum_code(v, 1)? {
            0 => Self::Manual,
            _ => Self::Auto,
        })
    }
}

/// PCS 运行模式选择（4002）。4 原为直流恒压，已取消，保留不用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunMode {
    #[default]
    None = 0,
    ConstantCurrent = 1,
    /// PCS 交流侧恒压，给定 4011。
    ConstantVoltage = 2,
    ConstantPower = 3,
    Vsg = 5,
}

impl RunMode {
    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_f64(v: f64) -> Option<Self> {
        Some(match enum_code(v, 5)? {
            0 => Self::None,
            1 => Self::ConstantCurrent,
            2 => Self::ConstantVoltage,
            3 => Self::ConstantPower,
            5 => Self::Vsg,
            _ => return None,
        })
    }
}

/// 并网无功调节方式（4003）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QMode {
    #[default]
    ReactivePower,
    PowerFactor,
}

impl QMode {
    pub fn code(self) -> u8 {
        match self {
            Self::ReactivePower => 0,
            Self::PowerFactor => 1,
        }
    }

    pub fn from_f64(v: f64) -> Option<Self> {
        Some(match enum_code(v, 1)? {
            0 => Self::ReactivePower,
            _ => Self::PowerFactor,
        })
    }
}

/// 有功/无功优先使能（4004）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PqPriority {
    #[default]
    Proportional,
    ActiveFirst,
    ReactiveFirst,
}

impl PqPriority {
    pub fn code(self) -> u8 {
        match self {
            Self::Proportional => 0,
            Self::ActiveFirst => 1,
            Self::ReactiveFirst => 2,
        }
    }

    pub fn from_f64(v: f64) -> Option<Self> {
        Some(match enum_code(v, 2)? {
            0 => Self::Proportional,
            1 => Self::ActiveFirst,
            _ => Self::ReactiveFirst,
        })
    }
}

/// 站运行状态（2204）：0 停机、1 启动中、2 运行、3 停机中、4 故障。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunState {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Fault,
}

impl RunState {
    pub fn code(self) -> u8 {
        match self {
            Self::Stopped => 0,
            Self::Starting => 1,
            Self::Running => 2,
            Self::Stopping => 3,
            Self::Fault => 4,
        }
    }
}

/// 并离网切换状态（2205）：0 空闲、1 切换中、2 成功、3 失败。P2 不执行切换，恒为空闲。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridSwitchState {
    #[default]
    Idle,
    Switching,
    Success,
    Failed,
}

impl GridSwitchState {
    pub fn code(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Switching => 1,
            Self::Success => 2,
            Self::Failed => 3,
        }
    }
}

/// 命令结果状态（2303）：0 无、1 执行中、2 已确认、3 失败、4 部分成功、5 结果未知。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CmdStatus {
    #[default]
    None,
    Executing,
    Confirmed,
    Failed,
    PartialSuccess,
    Unknown,
}

impl CmdStatus {
    pub fn code(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Executing => 1,
            Self::Confirmed => 2,
            Self::Failed => 3,
            Self::PartialSuccess => 4,
            Self::Unknown => 5,
        }
    }
}

/// 命令/执行的错误码（2304）。
pub mod cmd_error {
    pub const NONE: u32 = 0;
    /// 参数无效（入口已拒绝，正常不会出现在这里）
    pub const INVALID: u32 = 1;
    /// 权限拒绝（同上）
    pub const DENIED: u32 = 2;
    /// 下发失败：队列满或没有下行通道
    pub const DISPATCH_FAILED: u32 = 3;
    /// 回读确认超时
    pub const CONFIRM_TIMEOUT: u32 = 4;
    /// 启停等流程执行超时
    pub const EXEC_TIMEOUT: u32 = 5;
    /// 功能尚未实现
    pub const UNSUPPORTED: u32 = 6;
    /// 当前状态不允许
    pub const STATE: u32 = 7;
    /// EMU 重启时新配置无效或无法加载
    pub const CONFIG_INVALID: u32 = 8;
}

/// 保护原因位（2202）。
pub mod protect_code {
    /// 急停锁存
    pub const ESTOP: u32 = 1 << 0;
    /// 单元故障锁存
    pub const UNIT_FAULT: u32 = 1 << 1;
    /// 并网点数据失效（安全清零）
    pub const GRID_LOST: u32 = 1 << 2;
    /// 远程给定超时（安全清零）
    pub const REMOTE_TIMEOUT: u32 = 1 << 3;
    /// 有单元禁充（2 级告警、单体电压/温度越限或 BMS 数据不可用）
    pub const CHARGE_BLOCKED: u32 = 1 << 4;
    /// 有单元禁放
    pub const DISCHARGE_BLOCKED: u32 = 1 << 5;
}

/// 控制运行时对外发布的状态。
#[derive(Debug, Clone)]
pub struct ControlState {
    /// 控制层是否就绪（启动后为 true，停止前置 false）。
    pub ready: bool,
    pub authority: Authority,
    pub mode: ControlMode,
    pub run_mode: RunMode,
    pub q_mode: QMode,
    pub pq_priority: PqPriority,
    /// 并网有功给定（kW），4005 读回点 6005。
    pub p_set: f64,
    /// 并网无功给定（kvar），4006 读回点 6006。
    pub q_set: f64,
    /// 并网功率因数给定，4007 读回点 6007。
    pub pf_set: f64,
    pub standby_enable: bool,
    pub soc_balance_ctrl: u32,
    /// 功率调节死区（kW），4022。
    pub power_deadband: f64,
    /// 功率调节周期（ms），4023。
    pub power_period: f64,
    /// 功率调节速率（kW/s），4024。站级：全站有功目标每秒最大变化量，P3 起生效。
    pub power_ramp: f64,
    /// SOC 均衡死区（%），4025。
    pub soc_balance_deadband: f64,
    /// 充电涓流阈值（%），4026。
    pub trickle_chg_soc: f64,
    /// 放电涓流阈值（%），4027。
    pub trickle_dis_soc: f64,
    pub auto_strategy: u8,
    pub demand_limit: f64,
    pub antireflux_limit: f64,
    pub soc_min: f64,
    pub soc_max: f64,
    pub antireflux_enable: bool,
    pub pfr_enable: bool,
    pub agc_enable: bool,
    pub avc_enable: bool,
    pub protect_latched: bool,
    pub protect_code: u32,
    pub estop_active: bool,
    pub run_state: RunState,
    pub grid_switch_state: GridSwitchState,
    pub antireflux_active: bool,
    pub pfr_active: bool,
    pub agc_active: bool,
    pub avc_active: bool,
    pub safe_zero_active: bool,
    pub safe_zero_remaining_s: u32,
    pub cmd_last_id: u32,
    pub cmd_last_point: u32,
    pub cmd_last_status: CmdStatus,
    pub cmd_last_error: u32,
    pub cmd_dropped: u32,
    pub target_p: Option<f64>,
    pub target_q: Option<f64>,
    pub target_p_unallocated: Option<f64>,
    pub target_q_unallocated: Option<f64>,
    /// 心跳：每个发布周期加 1，溢出回绕（2110）。
    pub heartbeat: u32,
    /// 防逆流当前保守裕度（kW），1705。
    pub antireflux_margin: Option<f64>,
    /// 防逆流削减的有功（kW），1706；未起作用时为 0。
    pub antireflux_derate: Option<f64>,
    /// 一次调频当前附加的有功（kW），1707；放电为正。
    pub pfr_delta: Option<f64>,
    /// 自动模式下规划层的基准有功（kW），1708；手动模式下无效。
    pub plan_p: Option<f64>,
    /// 规划来源编码（2212）：0 无，2001–2004 电价时段（尖峰平谷），3000 需量控制，
    /// 10000 + id 计划曲线。
    pub plan_source: u32,
    /// 需量控制削减的充电功率（kW），1709。
    pub demand_derate: Option<f64>,
    /// 站并离网状态（2008）：Some(true) 离网，Some(false) 并网，None 未知（没有单元回报）。
    pub off_grid: Option<bool>,
    /// 各单元并离网状态不一致（2009）。
    pub grid_mode_mismatch: bool,
    /// 由 EMU 自动待机的单元数（2213）。
    pub standby_units: u32,
}

impl Default for ControlState {
    fn default() -> Self {
        Self {
            ready: false,
            authority: Authority::Local,
            mode: ControlMode::Manual,
            run_mode: RunMode::ConstantPower,
            q_mode: QMode::ReactivePower,
            pq_priority: PqPriority::Proportional,
            p_set: 0.0,
            q_set: 0.0,
            pf_set: 1.0,
            standby_enable: false,
            soc_balance_ctrl: 0,
            power_deadband: 0.0,
            power_period: 1000.0,
            // 实际初值由 Controller::new 设为全部单元额定功率之和（1 秒内可到满功率）。
            power_ramp: 0.0,
            soc_balance_deadband: 5.0,
            // 涓流阈值必须落在 SOC 上下限之内才有效（默认上下限 10/90）。
            trickle_chg_soc: 80.0,
            trickle_dis_soc: 20.0,
            auto_strategy: 0,
            demand_limit: 0.0,
            antireflux_limit: 0.0,
            soc_min: 10.0,
            soc_max: 90.0,
            antireflux_enable: false,
            pfr_enable: false,
            agc_enable: false,
            avc_enable: false,
            protect_latched: false,
            protect_code: 0,
            estop_active: false,
            run_state: RunState::Stopped,
            grid_switch_state: GridSwitchState::Idle,
            antireflux_active: false,
            pfr_active: false,
            agc_active: false,
            avc_active: false,
            safe_zero_active: false,
            safe_zero_remaining_s: 0,
            cmd_last_id: 0,
            cmd_last_point: 0,
            cmd_last_status: CmdStatus::None,
            cmd_last_error: cmd_error::NONE,
            cmd_dropped: 0,
            target_p: None,
            target_q: None,
            target_p_unallocated: None,
            target_q_unallocated: None,
            heartbeat: 0,
            antireflux_margin: None,
            antireflux_derate: None,
            pfr_delta: None,
            plan_p: None,
            plan_source: 0,
            demand_derate: None,
            off_grid: None,
            grid_mode_mismatch: false,
            standby_units: 0,
        }
    }
}
