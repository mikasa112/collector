//! `emu` 写入点：点号定义、取值校验和准入策略。
//!
//! 准入只有一处实现（[`EmuAdmission`]），API、北向、Lua 的写入都经过它。它读取控制运行时
//! 发布的最新状态做判断；运行时还会在执行时再校验一次状态，防止两者之间状态已变化。

use std::sync::Arc;

use collector_core::command::{AdmissionPolicy, Command, CommandError, Origin};
use collector_core::core::point::{PointId, PointRef};
use tokio::sync::watch;

use crate::config::EMU_DEVICE_ID;
use crate::model::{Authority, ControlMode, PqPriority, QMode, RunMode, StationState};

/// `emu` 的可写点。数值与 `docs/emu-points.md` §7、§8 一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WritePoint {
    Authority = 4001,
    RunMode = 4002,
    QMode = 4003,
    PqPriority = 4004,
    PSet = 4005,
    QSet = 4006,
    PfSet = 4007,
    VfVSet = 4008,
    VfFSet = 4009,
    CcISet = 4010,
    CvVSet = 4011,
    VsgVSet = 4012,
    VsgFSet = 4013,
    VsgP2Set = 4014,
    VsgQ2Set = 4015,
    DcChgVLimit = 4016,
    DcDisVLimit = 4017,
    DcChgILimit = 4018,
    DcDisILimit = 4019,
    StandbyEnable = 4020,
    SocBalanceCtrl = 4021,
    PowerDeadband = 4022,
    PowerPeriod = 4023,
    PowerRamp = 4024,
    SocBalanceDeadband = 4025,
    TrickleChgSoc = 4026,
    TrickleDisSoc = 4027,
    Mode = 4101,
    AutoStrategy = 4102,
    DemandLimit = 4103,
    AntirefluxLimit = 4104,
    SocMin = 4105,
    SocMax = 4106,
    RunCmd = 5001,
    FaultReset = 5002,
    EStop = 5003,
    Restart = 5004,
    GridModeCmd = 5005,
    AntirefluxEnable = 5101,
    PfrEnable = 5102,
    AgcEnable = 5103,
    AvcEnable = 5104,
}

impl WritePoint {
    pub const ALL: [WritePoint; 42] = [
        Self::Authority,
        Self::RunMode,
        Self::QMode,
        Self::PqPriority,
        Self::PSet,
        Self::QSet,
        Self::PfSet,
        Self::VfVSet,
        Self::VfFSet,
        Self::CcISet,
        Self::CvVSet,
        Self::VsgVSet,
        Self::VsgFSet,
        Self::VsgP2Set,
        Self::VsgQ2Set,
        Self::DcChgVLimit,
        Self::DcDisVLimit,
        Self::DcChgILimit,
        Self::DcDisILimit,
        Self::StandbyEnable,
        Self::SocBalanceCtrl,
        Self::PowerDeadband,
        Self::PowerPeriod,
        Self::PowerRamp,
        Self::SocBalanceDeadband,
        Self::TrickleChgSoc,
        Self::TrickleDisSoc,
        Self::Mode,
        Self::AutoStrategy,
        Self::DemandLimit,
        Self::AntirefluxLimit,
        Self::SocMin,
        Self::SocMax,
        Self::RunCmd,
        Self::FaultReset,
        Self::EStop,
        Self::Restart,
        Self::GridModeCmd,
        Self::AntirefluxEnable,
        Self::PfrEnable,
        Self::AgcEnable,
        Self::AvcEnable,
    ];

    pub fn id(self) -> PointId {
        self as PointId
    }

    pub fn from_id(id: PointId) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Authority => "authority",
            Self::RunMode => "run_mode",
            Self::QMode => "q_mode",
            Self::PqPriority => "pq_priority",
            Self::PSet => "grid.p_set",
            Self::QSet => "grid.q_set",
            Self::PfSet => "grid.pf_set",
            Self::VfVSet => "vf.v_set",
            Self::VfFSet => "vf.f_set",
            Self::CcISet => "cc.i_set",
            Self::CvVSet => "cv.v_set",
            Self::VsgVSet => "vsg.v_set",
            Self::VsgFSet => "vsg.f_set",
            Self::VsgP2Set => "vsg.p2_set",
            Self::VsgQ2Set => "vsg.q2_set",
            Self::DcChgVLimit => "dc.chg_v_limit",
            Self::DcDisVLimit => "dc.dis_v_limit",
            Self::DcChgILimit => "dc.chg_i_limit",
            Self::DcDisILimit => "dc.dis_i_limit",
            Self::StandbyEnable => "standby.enable",
            Self::SocBalanceCtrl => "soc_balance.ctrl",
            Self::PowerDeadband => "power.deadband",
            Self::PowerPeriod => "power.period",
            Self::PowerRamp => "power.ramp",
            Self::SocBalanceDeadband => "soc_balance.deadband",
            Self::TrickleChgSoc => "trickle.chg_soc",
            Self::TrickleDisSoc => "trickle.dis_soc",
            Self::Mode => "mode",
            Self::AutoStrategy => "auto.strategy",
            Self::DemandLimit => "demand.limit",
            Self::AntirefluxLimit => "antireflux.limit",
            Self::SocMin => "soc.min",
            Self::SocMax => "soc.max",
            Self::RunCmd => "run.cmd",
            Self::FaultReset => "fault.reset",
            Self::EStop => "estop",
            Self::Restart => "restart",
            Self::GridModeCmd => "grid_mode.cmd",
            Self::AntirefluxEnable => "antireflux.enable",
            Self::PfrEnable => "pfr.enable",
            Self::AgcEnable => "agc.enable",
            Self::AvcEnable => "avc.enable",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn resolve(point: &PointRef) -> Option<Self> {
        match point {
            PointRef::Id(id) => Self::from_id(*id),
            PointRef::Key(k) | PointRef::Name(k) => Self::from_key(k),
        }
    }

    /// 脉冲命令：不保存状态，每次写入都触发一次动作。
    pub fn is_pulse(self) -> bool {
        matches!(
            self,
            Self::RunCmd | Self::FaultReset | Self::EStop | Self::Restart | Self::GridModeCmd
        )
    }

    /// 读回点号：遥调 = 写点 + 2000；遥控电平点 = 写点 + 2000；脉冲命令没有读回点。
    pub fn readback_id(self) -> Option<PointId> {
        (!self.is_pulse()).then_some(self.id() + 2000)
    }

    /// 本阶段尚未实现的功能：入口直接拒绝，避免“已接受”后无人执行。
    pub fn unsupported_reason(self) -> Option<&'static str> {
        match self {
            Self::VfVSet
            | Self::VfFSet
            | Self::CcISet
            | Self::CvVSet
            | Self::VsgVSet
            | Self::VsgFSet
            | Self::VsgP2Set
            | Self::VsgQ2Set
            | Self::DcChgVLimit
            | Self::DcDisVLimit
            | Self::DcChgILimit
            | Self::DcDisILimit => Some("该给定的下发尚未实现，当前只支持恒功率模式"),
            _ => None,
        }
    }
}

/// 校验后的写入请求，交给运行时执行。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Write {
    pub point: WritePoint,
    pub value: f64,
}

fn integer_in(v: f64, max: u8) -> bool {
    crate::model::enum_code(v, max).is_some()
}

/// 只看取值本身是否合法（不看权限与状态）。`state` 用于和当前值相关的检查（如 SOC 上下限）。
pub fn check_value(point: WritePoint, v: f64, state: &StationState) -> Result<(), String> {
    if !v.is_finite() {
        return Err("取值必须是有限数".into());
    }
    let c = &state.control;
    let rated = state.rated_p_kw;
    let ok = match point {
        WritePoint::Authority => Authority::from_f64(v).is_some(),
        WritePoint::RunMode => match RunMode::from_f64(v) {
            Some(RunMode::None | RunMode::ConstantPower) => true,
            Some(_) => return Err("当前只支持 0 无 / 3 恒功率".into()),
            None => false,
        },
        WritePoint::QMode => QMode::from_f64(v).is_some(),
        WritePoint::PqPriority => PqPriority::from_f64(v).is_some(),
        WritePoint::Mode => ControlMode::from_f64(v).is_some(),
        WritePoint::AutoStrategy => integer_in(v, 3),
        WritePoint::PSet | WritePoint::QSet => {
            if v.abs() > rated + 1e-9 {
                return Err(format!("超出 ±{rated} 范围（全部单元额定功率之和）"));
            }
            true
        }
        WritePoint::PfSet => (0.5..=1.0).contains(&v.abs()),
        WritePoint::StandbyEnable
        | WritePoint::AntirefluxEnable
        | WritePoint::PfrEnable
        | WritePoint::AgcEnable
        | WritePoint::AvcEnable => integer_in(v, 1),
        WritePoint::SocBalanceCtrl => integer_in(v, 0x1f),
        WritePoint::PowerDeadband
        | WritePoint::DemandLimit
        | WritePoint::AntirefluxLimit
        | WritePoint::SocBalanceDeadband => v >= 0.0,
        WritePoint::PowerPeriod | WritePoint::PowerRamp => v > 0.0,
        WritePoint::TrickleChgSoc => (0.0..=100.0).contains(&v) && v > c.trickle_dis_soc,
        WritePoint::TrickleDisSoc => (0.0..=100.0).contains(&v) && v < c.trickle_chg_soc,
        WritePoint::SocMin => (0.0..=100.0).contains(&v) && v < c.soc_max,
        WritePoint::SocMax => (0.0..=100.0).contains(&v) && v > c.soc_min,
        WritePoint::RunCmd => integer_in(v, 1),
        WritePoint::FaultReset | WritePoint::EStop | WritePoint::Restart => v == 1.0,
        WritePoint::GridModeCmd => integer_in(v, 1),
        WritePoint::VfVSet
        | WritePoint::VfFSet
        | WritePoint::CcISet
        | WritePoint::CvVSet
        | WritePoint::VsgVSet
        | WritePoint::VsgFSet
        | WritePoint::VsgP2Set
        | WritePoint::VsgQ2Set
        | WritePoint::DcChgVLimit
        | WritePoint::DcDisVLimit
        | WritePoint::DcChgILimit
        | WritePoint::DcDisILimit => true,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("取值 {v} 不合法"))
    }
}

/// 来源类别：本地人员（API，或获授权的 Lua）与远程主站。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Local,
    Remote,
}

/// 权限矩阵，见 `docs/emu-points.md` §9。返回 `Err(原因)` 表示拒绝。
pub fn check_permission(
    point: WritePoint,
    origin: Origin,
    state: &StationState,
) -> Result<(), String> {
    let source = match origin {
        Origin::Api => Source::Local,
        Origin::Modbus | Origin::Iec104 => Source::Remote,
        Origin::Script => return Err("Lua 脚本无权写 emu".into()),
        Origin::Control => return Err("控制层不通过命令入口写 emu".into()),
    };
    let c = &state.control;
    let holder = match c.authority {
        Authority::Local => Source::Local,
        Authority::Remote => Source::Remote,
    };
    let is_holder = source == holder;
    let local_only = |what: &str| {
        if source == Source::Local {
            Ok(())
        } else {
            Err(format!("{what}只允许本地修改"))
        }
    };
    let holder_only = || {
        if is_holder {
            Ok(())
        } else {
            Err("当前控制权不在本来源".to_string())
        }
    };

    // 急停：任何时候、任何（非脚本）来源都允许。
    if point == WritePoint::EStop {
        return Ok(());
    }
    // 保护锁存 / 急停中：只允许复位、切换控制权（本地）、急停、重启。
    if c.protect_latched || c.estop_active {
        match point {
            WritePoint::FaultReset => {}
            WritePoint::Authority if source == Source::Local => {}
            WritePoint::Restart => {}
            _ => return Err("保护锁存或急停中，只允许故障复归".into()),
        }
    }

    match point {
        WritePoint::Authority => local_only("控制权"),
        WritePoint::Mode | WritePoint::AutoStrategy => local_only("控制模式与自动策略"),
        WritePoint::DcChgVLimit
        | WritePoint::DcDisVLimit
        | WritePoint::DcChgILimit
        | WritePoint::DcDisILimit => local_only("电池直流限值"),
        WritePoint::DemandLimit
        | WritePoint::AntirefluxLimit
        | WritePoint::SocMin
        | WritePoint::SocMax => local_only("站级限值"),
        WritePoint::AntirefluxEnable => local_only("防逆流投退"),
        WritePoint::FaultReset => {
            if source == Source::Local {
                Ok(())
            } else {
                holder_only()
            }
        }
        WritePoint::PSet => {
            holder_only()?;
            if c.mode != ControlMode::Manual {
                return Err("自动模式下有功由策略决定，拒绝写入并网有功给定".into());
            }
            if source == Source::Remote && !c.agc_enable {
                return Err("AGC 未投入".into());
            }
            Ok(())
        }
        WritePoint::QSet | WritePoint::PfSet => {
            holder_only()?;
            if source == Source::Remote && !c.avc_enable {
                return Err("AVC 未投入".into());
            }
            Ok(())
        }
        _ => holder_only(),
    }
}

/// 接入检查未通过（`auto_blockers` 非空）时拒绝进入自动闭环：切到自动模式、投入 AGC/AVC。
/// 退出方向（切回手动、退出 AGC/AVC）始终允许。已在自动闭环中时不强制退出，由运维处理。
pub fn check_auto_permitted(
    point: WritePoint,
    value: f64,
    state: &StationState,
) -> Result<(), String> {
    let entering = match point {
        WritePoint::Mode => value == 1.0,
        WritePoint::AgcEnable | WritePoint::AvcEnable => value != 0.0,
        _ => false,
    };
    if entering && !state.auto_permitted {
        let why = state.auto_blockers.first().map_or("未知", String::as_str);
        let more = state.auto_blockers.len().saturating_sub(1);
        let tail = if more > 0 {
            format!(" 等 {} 项", more + 1)
        } else {
            String::new()
        };
        return Err(format!("接入检查未通过，不能进入自动控制：{why}{tail}"));
    }
    Ok(())
}

/// 执行前再查一次与来源无关的状态条件：准入通过之后、执行之前状态可能已变化。
pub fn check_state(point: WritePoint, state: &StationState) -> Result<(), String> {
    let c = &state.control;
    if (c.protect_latched || c.estop_active)
        && !matches!(
            point,
            WritePoint::FaultReset
                | WritePoint::Authority
                | WritePoint::EStop
                | WritePoint::Restart
        )
    {
        return Err("保护锁存或急停中".into());
    }
    if point == WritePoint::PSet && c.mode != ControlMode::Manual {
        return Err("自动模式下拒绝并网有功给定".into());
    }
    if c.grid_switch_state == crate::model::GridSwitchState::Switching
        && matches!(
            point,
            WritePoint::RunCmd | WritePoint::Restart | WritePoint::GridModeCmd
        )
    {
        return Err("并离网切换中，拒绝启停、重启与再次切换".into());
    }
    Ok(())
}

/// 依赖关口电表的写入：未配置并网点时拒绝，避免“已接受”却永远不起作用。
///
/// 只拒绝“投入”和“生效”方向：退出功能、清零上限、切换到其他策略仍然允许，
/// 以便清理旧数据（例如从有电表的配置改成无电表后，已保存的投退状态可以被关掉）。
pub fn check_grid_meter(point: WritePoint, value: f64, state: &StationState) -> Result<(), String> {
    if state.grid.is_some() {
        return Ok(());
    }
    let needs_meter = match point {
        WritePoint::AntirefluxEnable | WritePoint::PfrEnable => value != 0.0,
        WritePoint::DemandLimit => value > 0.0,
        WritePoint::AutoStrategy => value == f64::from(crate::planner::strategy::DEMAND),
        _ => false,
    };
    if needs_meter {
        Err("未配置关口电表，该功能无法工作".into())
    } else {
        Ok(())
    }
}

/// 读取运行时状态做准入判断的策略对象，安装到 `CommandService`。
///
/// 只拦截目标为 `emu` 的命令；写真实设备的命令原样放行（它们的权限由各设备自身负责，
/// 将来如需禁止外部直写被控 PCS，在这里加规则）。
pub struct EmuAdmission {
    state: watch::Receiver<Arc<StationState>>,
}

impl EmuAdmission {
    pub fn new(state: watch::Receiver<Arc<StationState>>) -> Self {
        Self { state }
    }
}

impl AdmissionPolicy for EmuAdmission {
    fn check(&self, origin: Origin, command: &Command) -> Result<(), CommandError> {
        if command.device != EMU_DEVICE_ID {
            return Ok(());
        }
        let state = self.state.borrow().clone();
        if !state.control.ready {
            return Err(CommandError::Unavailable("站级控制未就绪".into()));
        }
        let point = WritePoint::resolve(&command.point.point).ok_or_else(|| {
            CommandError::Invalid(format!("emu 没有可写点 {:?}", command.point.point))
        })?;
        let value = command
            .point
            .value
            .as_f64()
            .map_err(|_| CommandError::Invalid("取值必须是数值".into()))?;
        if let Some(why) = point.unsupported_reason() {
            return Err(CommandError::Rejected(why.into()));
        }
        check_value(point, value, &state)
            .map_err(|e| CommandError::Invalid(format!("{}: {e}", point.key())))?;
        check_grid_meter(point, value, &state)
            .map_err(|e| CommandError::Rejected(format!("{}: {e}", point.key())))?;
        check_auto_permitted(point, value, &state)
            .map_err(|e| CommandError::Rejected(format!("{}: {e}", point.key())))?;
        check_permission(point, origin, &state)
            .map_err(|e| CommandError::Rejected(format!("{}: {e}", point.key())))?;
        // 急停任何时候都放行：状态检查只针对其他命令。
        if point == WritePoint::EStop {
            return Ok(());
        }
        check_state(point, &state)
            .map_err(|e| CommandError::Rejected(format!("{}: {e}", point.key())))
    }
}
