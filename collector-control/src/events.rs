//! 控制事件：由前后两个周期的站状态比较得出，纯函数。
//!
//! 写入执行事件由运行时在执行写入时直接记录（同一周期可能有多条写入，状态比较只能看到
//! 最后一条）；其余事件都在这里由状态变化推导，不在控制器各处埋点，因此不会漏记。

use serde::{Deserialize, Serialize};

use crate::model::{
    Authority, CmdStatus, ControlMode, GridSwitchState, Health, RunState, StationState,
    protect_code,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// 写入命令：执行、拒绝、结果。
    Command,
    /// 控制权、控制模式、自动策略、运行模式。
    Mode,
    /// 保护：急停、单元故障、安全清零。
    Protect,
    /// 站运行状态、并离网。
    Run,
    /// 单元健康状态变化。
    Unit,
    /// 控制层启动、停止、重启。
    System,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Command => "command",
            Self::Mode => "mode",
            Self::Protect => "protect",
            Self::Run => "run",
            Self::Unit => "unit",
            Self::System => "system",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Command,
            Self::Mode,
            Self::Protect,
            Self::Run,
            Self::Unit,
            Self::System,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Info,
    Warn,
    Alarm,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Alarm => "alarm",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Info, Self::Warn, Self::Alarm]
            .into_iter()
            .find(|l| l.as_str() == s)
    }
}

/// 未带时间的事件，时间由运行时统一加上。
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub kind: EventKind,
    pub level: Level,
    pub message: String,
}

impl Draft {
    pub fn new(kind: EventKind, level: Level, message: impl Into<String>) -> Self {
        Self {
            kind,
            level,
            message: message.into(),
        }
    }
}

/// 已存储的事件。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Event {
    pub id: i64,
    /// 本地时间 `YYYY-MM-DD HH:MM:SS.mmm`。
    pub at: String,
    pub kind: EventKind,
    pub level: Level,
    pub message: String,
}

fn authority_name(a: Authority) -> &'static str {
    match a {
        Authority::Local => "就地",
        Authority::Remote => "远程",
    }
}

fn mode_name(m: ControlMode) -> &'static str {
    match m {
        ControlMode::Manual => "手动",
        ControlMode::Auto => "自动",
    }
}

fn strategy_name(s: u8) -> &'static str {
    match s {
        1 => "计划曲线",
        2 => "削峰填谷",
        3 => "需量控制",
        _ => "无",
    }
}

fn run_name(r: RunState) -> &'static str {
    match r {
        RunState::Stopped => "停机",
        RunState::Starting => "启动中",
        RunState::Running => "运行",
        RunState::Stopping => "停机中",
        RunState::Fault => "故障",
    }
}

fn health_name(h: Health) -> &'static str {
    match h {
        Health::Online => "在线",
        Health::Offline => "离线",
        Health::Faulted => "故障",
        Health::Unbound => "未绑定",
    }
}

pub fn cmd_status_name(s: CmdStatus) -> &'static str {
    match s {
        CmdStatus::None => "无",
        CmdStatus::Executing => "执行中",
        CmdStatus::Confirmed => "已确认",
        CmdStatus::Failed => "失败",
        CmdStatus::PartialSuccess => "部分成功",
        CmdStatus::Unknown => "结果未知",
    }
}

fn switch_name(s: GridSwitchState) -> &'static str {
    match s {
        GridSwitchState::Idle => "空闲",
        GridSwitchState::Switching => "切换中",
        GridSwitchState::Success => "成功",
        GridSwitchState::Failed => "失败",
    }
}

/// 比较前后两个周期，得出事件。
/// 声明无电池数据的单元在每次配置生效时记一条提示（SOC、单体保护、SOC 均衡对它们不生效）。
pub fn no_battery_data(config: &crate::config::ControlConfig) -> Vec<Draft> {
    config
        .units
        .iter()
        .filter(|u| u.battery_data == crate::config::BatteryData::None)
        .map(|u| {
            Draft::new(
                EventKind::System,
                Level::Warn,
                format!("单元 {} 声明无电池数据运行，SOC 与单体保护不生效", u.id),
            )
        })
        .collect()
}

pub fn diff(prev: &StationState, next: &StationState) -> Vec<Draft> {
    use EventKind::*;
    use Level::*;
    let (a, b) = (&prev.control, &next.control);
    let mut out = Vec::new();
    let mut push = |k, l, m: String| out.push(Draft::new(k, l, m));

    if a.authority != b.authority {
        push(
            Mode,
            Info,
            format!(
                "控制权 {} → {}",
                authority_name(a.authority),
                authority_name(b.authority)
            ),
        );
    }
    if a.mode != b.mode {
        push(
            Mode,
            Info,
            format!("控制模式 {} → {}", mode_name(a.mode), mode_name(b.mode)),
        );
    }
    if a.auto_strategy != b.auto_strategy {
        push(
            Mode,
            Info,
            format!(
                "自动策略 {} → {}",
                strategy_name(a.auto_strategy),
                strategy_name(b.auto_strategy)
            ),
        );
    }
    if a.run_mode != b.run_mode {
        push(
            Mode,
            Info,
            format!("运行模式 {} → {}", a.run_mode.code(), b.run_mode.code()),
        );
    }

    if !a.estop_active && b.estop_active {
        push(Protect, Alarm, "急停".into());
    }
    if a.estop_active && !b.estop_active {
        push(Protect, Info, "急停已复归".into());
    }
    let bit = |c: u32, x: u32| c & x != 0;
    if !bit(a.protect_code, protect_code::GRID_LOST) && bit(b.protect_code, protect_code::GRID_LOST)
    {
        push(Protect, Alarm, "并网点数据失效".into());
    }
    if !bit(a.protect_code, protect_code::REMOTE_TIMEOUT)
        && bit(b.protect_code, protect_code::REMOTE_TIMEOUT)
    {
        push(Protect, Warn, "远程给定超时，回退为 0".into());
    }
    if !a.safe_zero_active && b.safe_zero_active {
        push(Protect, Alarm, "进入安全清零态".into());
    }
    if a.safe_zero_active && !b.safe_zero_active {
        push(Protect, Info, "退出安全清零态".into());
    }
    if !a.protect_latched && b.protect_latched && !b.estop_active {
        push(Protect, Alarm, "全部单元故障，站级保护锁存".into());
    }

    if a.run_state != b.run_state {
        let level = if b.run_state == RunState::Fault {
            Alarm
        } else {
            Info
        };
        push(
            Run,
            level,
            format!(
                "站运行状态 {} → {}",
                run_name(a.run_state),
                run_name(b.run_state)
            ),
        );
    }
    if a.grid_switch_state != b.grid_switch_state && b.grid_switch_state != GridSwitchState::Idle {
        let level = if b.grid_switch_state == GridSwitchState::Failed {
            Alarm
        } else {
            Info
        };
        push(
            Run,
            level,
            format!("并离网切换{}", switch_name(b.grid_switch_state)),
        );
    }
    if a.off_grid != b.off_grid && b.off_grid.is_some() && a.off_grid.is_some() {
        push(
            Run,
            Info,
            if b.off_grid == Some(true) {
                "站进入离网".to_string()
            } else {
                "站进入并网".to_string()
            },
        );
    }
    if a.standby_units != b.standby_units {
        push(
            Run,
            Info,
            format!("自动待机单元数 {} → {}", a.standby_units, b.standby_units),
        );
    }

    // 长命令（功率给定、启停、急停）的最终结果。
    if b.cmd_last_id == a.cmd_last_id
        && a.cmd_last_status == CmdStatus::Executing
        && b.cmd_last_status != CmdStatus::Executing
    {
        let level = match b.cmd_last_status {
            CmdStatus::Confirmed => Info,
            CmdStatus::PartialSuccess | CmdStatus::Unknown => Warn,
            _ => Alarm,
        };
        let mut msg = format!(
            "命令 #{} 点 {} {}",
            b.cmd_last_id,
            b.cmd_last_point,
            cmd_status_name(b.cmd_last_status)
        );
        if b.cmd_last_error != 0 {
            msg.push_str(&format!("，错误码 {}", b.cmd_last_error));
        }
        push(Command, level, msg);
    }

    // 单元健康状态。单元数不同（配置已变）时不比较。
    if prev.units.len() == next.units.len() {
        for (x, y) in prev.units.iter().zip(&next.units) {
            if x.health != y.health {
                let level = match y.health {
                    Health::Online => Info,
                    Health::Faulted => Alarm,
                    _ => Warn,
                };
                let mut msg = format!(
                    "单元 {} {} → {}",
                    y.id,
                    health_name(x.health),
                    health_name(y.health)
                );
                if let Some(r) = &y.reason {
                    msg.push_str(&format!("（{r}）"));
                }
                push(Unit, level, msg);
            }
            // 告警：逐条记录出现与消除。
            for name in y.alarms.iter().filter(|n| !x.alarms.contains(n)) {
                push(Unit, Warn, format!("单元 {} 告警：{name}", y.id));
            }
            for name in x.alarms.iter().filter(|n| !y.alarms.contains(n)) {
                push(Unit, Info, format!("单元 {} 告警消除：{name}", y.id));
            }
            let blk = |c: bool, d: bool| match (c, d) {
                (true, true) => "禁充禁放",
                (true, false) => "禁充",
                (false, true) => "禁放",
                (false, false) => "正常",
            };
            if (x.chg_blocked, x.dis_blocked) != (y.chg_blocked, y.dis_blocked) {
                let level = if y.chg_blocked || y.dis_blocked {
                    Alarm
                } else {
                    Info
                };
                let mut msg = format!(
                    "单元 {} {} → {}",
                    y.id,
                    blk(x.chg_blocked, x.dis_blocked),
                    blk(y.chg_blocked, y.dis_blocked)
                );
                if !y.block_reasons.is_empty() {
                    msg.push_str(&format!("（{}）", y.block_reasons.join("；")));
                }
                push(Protect, level, msg);
            }
        }
    }
    out
}
