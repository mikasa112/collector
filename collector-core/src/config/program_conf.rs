use serde::Deserialize;

/// 功能特性配置，对应 config.json 中的 `program` 字段
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct Program {
    pub emu: EmuProgram,
    pub http: HttpProgram,
    #[serde(rename = "mod")]
    pub mod_: ModProgram,
    pub north_modbus: NorthModbusProgram,
    pub north_iec104: NorthIec104Program,
    pub eg25_gl: Eg25Gl,
    pub mqtt: MqttProgram,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct EmuProgram {
    pub enable: bool,
    /// 可选策略开关，默认全部关闭，需按项目显式开启。
    /// EMU 运行时、故障诊断是基础功能，始终启用，不在此列。
    pub strategies: EmuStrategies,
    /// 协调控制（AGC/AVC）的成员与参数，仅 `strategies.coordinator` 开启时使用
    pub coordinator: CoordinatorProgram,
}

/// 设备下的一个点位
#[derive(Deserialize, Debug, Clone)]
pub struct PointAddr {
    pub dev: String,
    pub point: u32,
}

fn default_comm_point() -> u32 {
    0xFFFF
}

/// EMU 可选策略的启停，启动时读取，运行中不可切换
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct EmuStrategies {
    /// 协调控制（AGC/AVC）：把多台成员（下级控制器或多台 PCS）合并成一个有功、无功分配系统，
    /// 由 EMU 统一对外提供总有功、总无功等点位，详见 `EMU点位.md` 的“协调控制”一节
    pub coordinator: bool,
    /// SOC 保护：按充放电 SOC 限值得出充放电许可，禁充禁放时钳位有功功率。
    /// 关闭后许可恒为“正常”，电池 SOC 越限不再有任何软件保护，仅依赖 BMS 自身保护
    pub soc_protect: bool,
    /// 热管理
    pub tms: bool,
    /// 计划曲线
    pub planned_curve: bool,
    /// TDengine 落库（开启时才会初始化 TDengine 连接）
    pub taos_writer: bool,
    /// 功率保护：防逆流、需量保护及其周期复评、参数点位 11~16
    pub power_guard: bool,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct HttpProgram {
    pub enable: bool,
    pub ip: String,
    pub port: u16,
}

impl Default for HttpProgram {
    fn default() -> Self {
        Self {
            enable: true,
            ip: "0.0.0.0".to_string(),
            port: 9091,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct ModProgram {
    pub enable: bool,
    pub path: String,
}

impl Default for ModProgram {
    fn default() -> Self {
        Self {
            enable: true,
            path: "lua_scripts".to_string(),
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct NorthModbusProgram {
    pub enable: bool,
    pub north_modbus_host: String,
    pub north_modbus_port: u16,
    pub north_modbus_conf: String,
}

/// 北向 IEC 104 子站，点表见 `docs/iec104_server_config.md`
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct NorthIec104Program {
    pub enable: bool,
    pub host: String,
    pub port: u16,
    /// 点表 xlsx 路径
    pub conf: String,
    /// 最大同时连接数，0 为库默认
    pub max_connections: i32,
    /// 多主站同时在线时各自独立收到突发上送
    pub multi_master: bool,
    /// 两步命令从选择到执行的最长间隔
    pub select_timeout_ms: u64,
    /// 为 true 时执行命令必须先有选择
    pub require_select: bool,
}

impl Default for NorthIec104Program {
    fn default() -> Self {
        Self {
            enable: false,
            host: "0.0.0.0".to_string(),
            port: 2404,
            conf: String::new(),
            max_connections: 0,
            multi_master: false,
            select_timeout_ms: 30_000,
            require_select: false,
        }
    }
}

/// 协调控制（AGC/AVC）：把多台成员（下级控制器或多台 PCS）合并成一个有功、无功分配系统，
/// 由 EMU（`crate::runtime::emu`）统一对外提供总有功、总无功等点位。说明见 `EMU点位.md`。
/// 作为 EMU 的一个可选策略，没有独立的 `enable`，由 `EmuStrategies::coordinator` 控制。
#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct CoordinatorProgram {
    /// 聚合、分配的周期
    pub tick_ms: u64,
    /// 远方状态下，北向连接全部断开超过该时间后，总设定值清零；0 表示不启用
    pub upstream_timeout_ms: u64,
    /// 有功分配死区(kW)：新设定值与上次下发值之差小于它不重复下发（目标为 0 时除外）
    pub p_deadband: f64,
    /// 无功分配死区(kvar)
    pub q_deadband: f64,
    /// 符号约定：`true` 正放负充，`false` 正充负放。总有功/无功设定值、实测值都按它，
    /// 且必须与北向一致；成员自己的点位口径可用 `CoordinatorMember` 上的字段单独覆盖。
    /// 没有默认值，启用时必须明确填写，否则拒绝启动。
    pub positive_is_discharge: Option<bool>,
    /// 某成员由不可用恢复为可用，需连续多少个周期（1s/周期）检测正常；变为不可用立即生效
    pub recover_ticks: u32,
    pub members: Vec<CoordinatorMember>,
}

impl Default for CoordinatorProgram {
    fn default() -> Self {
        Self {
            tick_ms: 500,
            upstream_timeout_ms: 60_000,
            p_deadband: 1.0,
            q_deadband: 1.0,
            positive_is_discharge: None,
            recover_ticks: 3,
            members: Vec::new(),
        }
    }
}

/// 一台成员（下级控制器或一台 PCS）。各点位都是该设备在 DataCenter 里的点 id，
/// 设定值、实测值默认采用 `CoordinatorProgram::positive_is_discharge` 的符号约定，
/// 可用本结构上的 `p_set_positive_is_discharge`、`p_actual_positive_is_discharge` 单独覆盖。
#[derive(Deserialize, Debug, Clone)]
pub struct CoordinatorMember {
    /// DataCenter 里的设备 id
    pub dev: String,
    /// 额定视在容量(kVA)：用于 P²+Q²≤S² 约束，没有 `rated_kw` 时也是有功的容量与权重基数
    pub rated_kva: f64,
    /// 有功的容量与权重基数(kW)；不填则取 `rated_kva`。两者不同的典型场景是 PCS 的有功额定小于视在额定
    #[serde(default)]
    pub rated_kw: Option<f64>,
    pub p_set: u32,
    pub q_set: u32,
    pub p_actual: u32,
    pub q_actual: u32,
    /// 最大可充电功率点位（正数，瞬时值，随 SOC、温度变化）；不填则认为始终可按 `rated_kw` 满额充放
    #[serde(default)]
    pub p_max_charge: Option<u32>,
    /// 最大可放电功率点位（正数，瞬时值）；不填则认为始终可按 `rated_kw` 满额充放
    #[serde(default)]
    pub p_max_discharge: Option<u32>,
    /// 无功上限、下限点位（带符号），设备没有这两个点时不填，只按额定容量约束；必须同时填或同时不填
    #[serde(default)]
    pub q_upper: Option<u32>,
    #[serde(default)]
    pub q_lower: Option<u32>,
    /// 设备通信状态点位，值为 0 表示正常，默认 0xFFFF（与 `collector_core::config::iec104_conf::COMM_STATUS_ID` 同约定）
    #[serde(default = "default_comm_point")]
    pub comm_point: u32,
    /// 故障状态点位，非 0 或读不到视为故障；不填则不判断故障
    #[serde(default)]
    pub fault: Option<PointAddr>,
    /// SOC 点位，可来自 BCU 或成员自身；开启 SOC 保护/加权时，缺失有效 SOC 的成员不参与有功分配。
    #[serde(default)]
    pub soc: Option<PointAddr>,
    /// 并离网状态：0停机、1并网、2离网、3冲突、255未知；缺省为未知
    #[serde(default)]
    pub grid_mode: Option<PointAddr>,
    /// `p_set` 点位是否正放负充；不填则沿用 `CoordinatorProgram::positive_is_discharge`
    #[serde(default)]
    pub p_set_positive_is_discharge: Option<bool>,
    /// `p_actual` 点位是否正放负充；不填则沿用 `CoordinatorProgram::positive_is_discharge`
    #[serde(default)]
    pub p_actual_positive_is_discharge: Option<bool>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Eg25Gl {
    pub enable: bool,
}

impl Default for Eg25Gl {
    fn default() -> Self {
        Self { enable: true }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct MqttProgram {
    pub enable: bool,
    pub mqtt_host: String,
    pub mqtt_port: u16,
    pub mqtt_username: String,
    pub mqtt_password: String,
    pub mqtt_yt: String,
    pub mqtt_yk: String,
}
