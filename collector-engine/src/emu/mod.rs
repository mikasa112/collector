//! # 功率符号约定
//!
//! EMU 内部只有一种口径，叫 **EMU 口径：正充负放**（正为充电，负为放电）。
//! 下面这些量都按它：字段 `pcs_active_power`（pcs/2003）、钳制层的请求值与放行值、计划曲线。
//!
//! 设备点位自己的口径各不相同，**只在下面这些“切换点”做换算**，其余代码一律使用 EMU 口径，
//! 不要在别处再取反：
//!
//! | 切换点 | 方向 | 说明 |
//! |---|---|---|
//! | [`power_guard::PcsPowerSource`] | 点位 → EMU | 单台：字段 `pcs_actual_power`（负充正放）取反；协调控制：点位 20 按协调控制约定换算。供防逆流、需量保护使用 |
//! | [`power_guard::PowerDispatchGuard`] 拦截点位 18 | 协调控制 ↔ EMU | 按协调控制约定换成 EMU 口径交给各策略，钳完换回 |
//! | `dispatch_power` | EMU → 协调控制 | 计划曲线等按 EMU 口径给出的值，换算后写点位 18 |
//! | [`crate::power_alloc::p_range_from_max`] | 可充可放 → 区间 | 由参数 `positive_is_discharge` 决定区间方向，EMU 传 `false` |
//!
//! 另外两种口径不经过 EMU 口径，注意区分：
//! - 关口表有功功率：取电为正，反送为负，与充放电无关；
//! - **协调控制（AGC/AVC）有自己独立的 `positive_is_discharge`**（`program.emu.coordinator`），
//!   点位 18~25（总有功/无功设定、实测、上下限）都按它，不是 EMU 口径；
//!   `coordinator::convert_sign` 是这一侧唯一的换算函数，成员自己的 `p_set`、`p_actual`
//!   点位可以再单独覆盖，见 `coordinator` 模块文档和 `EMU点位.md` 的“协调控制”一节。

use collector_core::{core::point::PointRef, field::FieldSpec, field_spec};

pub(crate) mod alarm;
mod cmd;
pub(crate) mod coordinator;
pub mod core;
mod emu_runtime;
mod fault;
mod guard_runtime;
mod planned_curve;
pub mod power_guard;
mod taos;
mod tms;

/// 向"有功功率目标"下发：协调控制开启时发给总有功设定（点位 18，按协调控制自己的符号
/// 约定换算后再发），否则发给单台字段 `pcs_active_power`（EMU 口径）
pub(crate) async fn dispatch_power(
    coordinator_enabled: bool,
    value: f64,
) -> Result<(), crate::strategy::StrategyError> {
    use collector_core::core::point::{DownDataPoint, Val};
    if coordinator_enabled {
        let sign = collector_core::config::config_provider::config_provider()
            .program()
            .emu
            .coordinator
            .positive_is_discharge
            .unwrap_or(false);
        let raw = coordinator::convert_sign(value, false, sign);
        collector_core::center::data_center()
            .dispatch(
                "emu",
                vec![DownDataPoint {
                    point: PointRef::Id(TOTAL_P_SET.id),
                    value: Val::F64(raw),
                }],
            )
            .await?;
    } else {
        collector_core::field::field_registry()
            .dispatch("pcs_active_power", Val::F64(value))
            .await?;
    }
    Ok(())
}

/// EMU 功能点位：ID 与 Key 成对声明，避免两个常量各写各的。
pub(crate) struct Point {
    pub id: u32,
    pub key: &'static str,
}

impl Point {
    /// 下发点是否指向本点位（按 ID 或 Key 匹配）
    pub(crate) fn matches(&self, p: &PointRef) -> bool {
        match p {
            PointRef::Id(id) => *id == self.id,
            PointRef::Key(key) => key == self.key,
            _ => false,
        }
    }
}

macro_rules! point {
    ($name:ident, $id:expr, $key:expr) => {
        pub(crate) const $name: Point = Point { id: $id, key: $key };
    };
}

// EMU功能点位常量定义
point!(OPERATION_MODE, 1, "operation_mode");
point!(PERMISSION, 2, "permission");
point!(HEALTH_STATUS, 3, "health_status");
point!(CHARGE_SOC_LIMIT, 4, "charge_soc_limit");
point!(DISCHARGE_SOC_LIMIT, 5, "discharge_soc_limit");
point!(PLANNED_CURVE, 6, "planned_curve");
point!(EMU_POWER, 7, "emu_power");
point!(RUN_MODE, 8, "run_mode");
point!(CONTROL_SOURCE, 9, "control_source");
point!(SYS_TMS_MODE, 10, "sys_tms_mode");
// 防逆流、需量保护参数（可读可写，由 guard_runtime 处理并回读）
point!(ANTI_BACKFLOW_ENABLE, 11, "anti_backflow_enable");
point!(ANTI_BACKFLOW_THRESHOLD, 12, "anti_backflow_threshold");
point!(ANTI_BACKFLOW_HYSTERESIS, 13, "anti_backflow_hysteresis");
point!(DEMAND_GUARD_ENABLE, 14, "demand_guard_enable");
point!(DEMAND_LIMIT, 15, "demand_limit");
point!(DEMAND_HYSTERESIS, 16, "demand_hysteresis");
// 并离网状态（只读），由 PCS 并网状态(1007)、VF离网状态(1008)联合得出
point!(GRID_MODE, 17, "grid_mode");
// 协调控制（AGC/AVC，仅 strategies.coordinator 开启时有意义）。
// 18~25 用协调控制自己的符号约定（program.emu.coordinator.positive_is_discharge），不是 EMU 口径
point!(TOTAL_P_SET, 18, "total_p_set");
point!(TOTAL_Q_SET, 19, "total_q_set");
point!(TOTAL_P, 20, "total_p");
point!(TOTAL_Q, 21, "total_q");
point!(P_UPPER, 22, "p_upper");
point!(P_LOWER, 23, "p_lower");
point!(Q_UPPER, 24, "q_upper");
point!(Q_LOWER, 25, "q_lower");
point!(AGC_INC_BLOCK, 26, "agc_inc_block");
point!(AGC_DEC_BLOCK, 27, "agc_dec_block");
point!(AVC_INC_BLOCK, 28, "avc_inc_block");
point!(AVC_DEC_BLOCK, 29, "avc_dec_block");
point!(P_UNMET, 30, "agc_unmet");
point!(Q_UNMET, 31, "avc_unmet");
point!(AVAILABLE_MEMBERS, 32, "available_members");

/// EMU 用到的全部逻辑字段，集中在此声明并统一注入 [`collector_core::field::field_registry`]，
/// 不再由各策略各自声明、逐个注册。
pub(crate) const FIELDS: &[FieldSpec] = &[
    field_spec!("bcu_comm_status", "BCU通信状态", Read, "bcu", Id(34)),
    field_spec!("soc", "SOC", Read, "bcu", Id(32)),
    field_spec!("bcu_current", "BCU电流(负充正放)", Read, "bcu", Id(46)),
    field_spec!(
        "pcs_grid_connected",
        "PCS并网状态(1并网)",
        Read,
        "pcs",
        Id(1007)
    ),
    field_spec!(
        "pcs_off_grid",
        "PCS VF离网状态(1离网)",
        Read,
        "pcs",
        Id(1008)
    ),
    field_spec!(
        "pcs_active_power",
        "PCS有功功率设定(正充负放)",
        ReadWrite,
        "pcs",
        Id(2003)
    ),
    // 以下为上电命令（EmuPower）用到的字段
    field_spec!(
        "bcu_dev_comm",
        "BCU设备通信状态(0正常)",
        Read,
        "bcu",
        Id(0xFFFF)
    ),
    field_spec!(
        "pcs_dev_comm",
        "PCS设备通信状态(0正常)",
        Read,
        "pcs",
        Id(0xFFFF)
    ),
    field_spec!("bcu_power_on", "BCU上电", Write, "bcu", Id(3)),
    field_spec!("pcs_remote", "PCS远程控制", Write, "pcs", Id(3006)),
    field_spec!("pcs_clear_fault", "PCS清除故障", Write, "pcs", Id(3000)),
    field_spec!("pcs_start", "PCS开机", Write, "pcs", Id(3001)),
    field_spec!("pcs_vf_mode", "PCS VF离网模式", Write, "pcs", Id(2005)),
    field_spec!(
        "pcs_vf_voltage",
        "PCS离网输出给定电压",
        Write,
        "pcs",
        Id(2006)
    ),
];

/// 热管理独有的字段，仅在 `program.emu.strategies.tms` 开启时注册。
pub(crate) const TMS_FIELDS: &[FieldSpec] = &[
    field_spec!("bcu_temp_max", "电池最高温度", Read, "bcu", Id(19)),
    field_spec!("bcu_temp_min", "电池最低温度", Read, "bcu", Id(23)),
    field_spec!("bcu_temp_avg", "电池平均温度", Read, "bcu", Id(27)),
    field_spec!("tms_enable", "热管理机组启停", Write, "tms", Id(2000)),
    field_spec!(
        "tms_mode",
        "热管理机组模式(1制冷2制热3循环)",
        Write,
        "tms",
        Id(2001)
    ),
    field_spec!(
        "tms_cooling_outlet_temp",
        "制冷出水温度设定",
        Write,
        "tms",
        Id(2002)
    ),
    field_spec!(
        "tms_heating_outlet_temp",
        "制热出水温度设定",
        Write,
        "tms",
        Id(2004)
    ),
];

/// 功率保护（防逆流、需量保护）独有的字段，仅在 `program.emu.strategies.power_guard` 开启时注册。
pub(crate) const POWER_GUARD_FIELDS: &[FieldSpec] = &[
    // 先预留占位（ID 9999 并不存在），上线前在字段绑定页改绑到真实点位；
    // 未绑定时防逆流会保守地禁止放电，因此默认关闭的保护功能不受影响
    field_spec!(
        "grid_active_power",
        "关口表有功功率(取电正反送负)",
        Read,
        "grid_meter",
        Id(9999)
    ),
    field_spec!(
        "pcs_actual_power",
        "PCS总输出有功功率(负充正放)",
        Read,
        "pcs",
        Id(11)
    ),
];
