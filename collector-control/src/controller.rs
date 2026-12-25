//! 控制器：保护、目标计算、分配与执行器。
//!
//! 纯同步状态机：[`Controller::step`] 读一次站采样结果和待处理的写入，产出对设备的下发
//! 动作，并把控制状态写回 [`StationState::control`]。不做 I/O，时间由调用方传入，
//! 因此可以不依赖 tokio 做确定性测试。
//!
//! 本阶段（P2）的范围：
//! - 手动模式、恒功率；有功/无功给定按单元可用容量比例分配（P3 做 SOC 均衡与爬坡细化）
//! - 保护：急停锁存、单元故障锁存、SOC 上下限、可用容量钳位、上游失联安全清零
//! - 执行器：去重下发、回读确认/超时、周期性重写（作为 PCS 通讯看门狗的存活信号）
//! - 启停流程

use std::time::{Duration, Instant};

use collector_core::core::point::{DownDataPoint, Val};

use crate::allocate::{
    BalanceParams, UnitInput, allocate_p, allocate_q, apply_trickle, scale_proportional,
    shrink_p_for_q,
};
use crate::command::{Write, WritePoint};
use crate::config::{Binding, ControlConfig, UnitConfig};
use crate::model::{
    Authority, CmdStatus, ControlMode, ControlState, GridSwitchState, Health, PqPriority, QMode,
    RunMode, RunState, StationState, cmd_error, protect_code,
};

/// 一次下发：目标设备与点位。
#[derive(Debug, Clone)]
pub struct Dispatch {
    pub device: String,
    pub points: Vec<DownDataPoint>,
}

/// 下发结果，由运行时回报给控制器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchResult {
    Queued,
    Failed,
}

/// 写入在未确认前的状态。
#[derive(Debug, Clone)]
struct Pending {
    value: f64,
    sent_at: Instant,
}

/// 单个单元的执行器状态。
#[derive(Debug, Clone, Default)]
struct UnitExec {
    /// 最近一次下发的有功设定（内部值，kW），None 表示尚未下发。
    p_sent: Option<f64>,
    q_sent: Option<f64>,
    p_pending: Option<Pending>,
    q_pending: Option<Pending>,
    last_write: Option<Instant>,
    /// 最近一次下发启停/急停/复位命令的时间，用于限制脉冲命令的重发频率。
    cmd_sent_at: Option<Instant>,
    /// 设备故障锁存：故障出现即锁存，故障复归后才清除。
    fault_latched: bool,
    /// 当前功率命令下，该单元是否有设定值回读确认超时。
    confirm_failed: bool,
    /// 最近一次下发并离网命令的时间。
    grid_sent_at: Option<Instant>,
    /// 分配连续为 0 的起始时间（自动待机计时）。
    zero_since: Option<Instant>,
    /// 由 EMU 自动待机。逻辑上仍算可用：需要容量时由 EMU 唤醒。
    standby_by_emu: bool,
    /// 最近一次下发待机或唤醒命令的时间。
    standby_sent_at: Option<Instant>,
    /// 唤醒命令已下发、尚未运行。
    waking_since: Option<Instant>,
    /// 单体电压/温度越限的闭锁状态，按回差恢复。
    cell_v_low: bool,
    cell_v_high: bool,
    cell_t_high: bool,
    cell_t_low: bool,
}

/// 本周期的分配结果，供自动待机判断。
#[derive(Clone, Copy)]
struct AllocView<'a> {
    inputs: &'a [UnitInput],
    p_alloc: &'a [f64],
    q_alloc: &'a [f64],
    p_target: f64,
}

/// 并离网切换流程。
#[derive(Debug, Clone, Copy)]
struct GridFlow {
    /// 目标：true 离网，false 并网。
    off_grid: bool,
    deadline: Instant,
}

/// 启停流程。
#[derive(Debug, Clone)]
enum RunFlow {
    Idle,
    Starting { deadline: Instant },
    Stopping { deadline: Instant },
}

pub struct Controller {
    config: std::sync::Arc<ControlConfig>,
    state: ControlState,
    units: Vec<UnitExec>,
    run_flow: RunFlow,
    /// 远程给定最近刷新时间（远程控制权下 4005/4006/4007 的写入时间）。
    remote_refreshed: Option<Instant>,
    /// 进入安全清零的时间。
    safe_zero_since: Option<Instant>,
    /// 安全清零超时后是否已下发过停机。
    safe_zero_stopped: bool,
    /// 当前命令结果对应的超时期限。
    cmd_deadline: Option<Instant>,
    /// 周期性重写间隔：作为 PCS 通讯看门狗的存活信号，确认超时的一半。
    refresh: Duration,
    /// 两次下发之间的最小间隔（功率调节周期）。
    last_alloc: Option<Instant>,
    /// 上一周期可分配单元集合；集合变化（故障退出、恢复、上线）时立即重新分配。
    last_ids: Vec<usize>,
    /// 爬坡后的站级有功目标（kW）与上次更新时间。
    ramped_p: f64,
    ramped_at: Option<Instant>,
    /// 本周期爬坡后的目标是否发生了变化（包括刚好到达目标的最后一步）。
    ramp_moved: bool,
    /// 全站额定有功（kW）。
    rated_kw: f64,
    /// 远程有功给定最近刷新时间（AGC 起作用判定）。
    agc_refreshed: Option<Instant>,
    /// 远程无功给定最近刷新时间（AVC 起作用判定）。
    avc_refreshed: Option<Instant>,
    /// 规划层输入：电价表与计划曲线。由运行时在启动和数据修改后更新。
    tariff: crate::schedule::Tariff,
    curves: Vec<crate::schedule::PlanCurve>,
    /// 当前时间（本地时间），由 `step` 的调用方提供；规划层按它取时段。
    wall: Option<chrono::NaiveDateTime>,
    /// 本周期规划层的输出，在 `station_target` 中使用。
    plan: Option<crate::planner::Plan>,
    /// 防逆流上限的保持值：（计算时的并网点采集计数，允许的最大站有功）。
    /// 只在并网点有新采样时重新计算，见 `apply_grid_functions`。
    antireflux_hold: Option<(u64, f64)>,
    /// 故障复归后待向故障单元下发的复位命令。
    reset_pending: bool,
    grid_flow: Option<GridFlow>,
    /// 最近一次启停命令的意图：没有运行状态反馈的单元据此判断是否运行。
    /// `None` 表示 EMU 启动后尚未下发过启停命令。
    commanded_run: Option<bool>,
}

impl Controller {
    pub fn new(config: std::sync::Arc<ControlConfig>) -> Self {
        let state = ControlState {
            soc_min: config.soc_min,
            soc_max: config.soc_max,
            power_ramp: config.units.iter().map(|u| u.p_rated_kw).sum(),
            ..ControlState::default()
        };
        let units = vec![UnitExec::default(); config.units.len()];
        let rated_kw: f64 = config.units.iter().map(|u| u.p_rated_kw).sum();
        let refresh = Duration::from_millis((config.confirm_timeout_ms / 2).max(1));
        Self {
            config,
            state,
            units,
            run_flow: RunFlow::Idle,
            remote_refreshed: None,
            safe_zero_since: None,
            safe_zero_stopped: false,
            cmd_deadline: None,
            refresh,
            last_alloc: None,
            last_ids: Vec::new(),
            ramped_p: 0.0,
            ramped_at: None,
            ramp_moved: false,
            rated_kw,
            agc_refreshed: None,
            avc_refreshed: None,
            antireflux_hold: None,
            tariff: Default::default(),
            curves: Vec::new(),
            wall: None,
            plan: None,
            reset_pending: false,
            commanded_run: None,
            grid_flow: None,
        }
    }

    pub fn state(&self) -> &ControlState {
        &self.state
    }

    pub fn set_ready(&mut self, ready: bool) {
        self.state.ready = ready;
    }

    /// 处理一次写入。调用前已经过准入检查；这里只再做与执行相关的状态检查。
    pub fn apply_write(&mut self, cmd_id: u32, write: Write, now: Instant) {
        let c = &mut self.state;
        c.cmd_last_id = cmd_id;
        c.cmd_last_point = write.point.id();
        c.cmd_last_error = cmd_error::NONE;
        c.cmd_last_status = CmdStatus::Confirmed;
        self.cmd_deadline = None;
        let v = write.value;
        match write.point {
            WritePoint::Authority => {
                let next = Authority::from_f64(v).unwrap_or(c.authority);
                if next != c.authority {
                    // 切换控制权：上一个持权方的给定清零，由新持权方重新下发。
                    c.p_set = 0.0;
                    c.q_set = 0.0;
                    c.pf_set = 1.0;
                }
                c.authority = next;
                self.remote_refreshed = None;
                self.agc_refreshed = None;
                self.avc_refreshed = None;
            }
            WritePoint::Mode => c.mode = ControlMode::from_f64(v).unwrap_or(c.mode),
            WritePoint::RunMode => c.run_mode = RunMode::from_f64(v).unwrap_or(c.run_mode),
            WritePoint::QMode => c.q_mode = QMode::from_f64(v).unwrap_or(c.q_mode),
            WritePoint::PqPriority => {
                c.pq_priority = PqPriority::from_f64(v).unwrap_or(c.pq_priority)
            }
            WritePoint::PSet => {
                c.p_set = v;
                self.mark_remote(now);
                if self.state.authority == Authority::Remote {
                    self.agc_refreshed = Some(now);
                }
                self.expect_power(now);
            }
            WritePoint::QSet | WritePoint::PfSet => {
                if write.point == WritePoint::QSet {
                    c.q_set = v;
                } else {
                    c.pf_set = v;
                }
                self.mark_remote(now);
                if self.state.authority == Authority::Remote {
                    self.avc_refreshed = Some(now);
                }
                self.expect_power(now);
            }
            WritePoint::StandbyEnable => c.standby_enable = v != 0.0,
            WritePoint::SocBalanceCtrl => c.soc_balance_ctrl = v as u32,
            WritePoint::PowerDeadband => c.power_deadband = v,
            WritePoint::PowerPeriod => c.power_period = v,
            WritePoint::PowerRamp => c.power_ramp = v,
            WritePoint::SocBalanceDeadband => c.soc_balance_deadband = v,
            WritePoint::TrickleChgSoc => c.trickle_chg_soc = v,
            WritePoint::TrickleDisSoc => c.trickle_dis_soc = v,
            WritePoint::AutoStrategy => c.auto_strategy = v as u8,
            WritePoint::DemandLimit => c.demand_limit = v,
            WritePoint::AntirefluxLimit => c.antireflux_limit = v,
            WritePoint::SocMin => c.soc_min = v,
            WritePoint::SocMax => c.soc_max = v,
            WritePoint::AntirefluxEnable => c.antireflux_enable = v != 0.0,
            WritePoint::PfrEnable => c.pfr_enable = v != 0.0,
            WritePoint::AgcEnable => c.agc_enable = v != 0.0,
            WritePoint::AvcEnable => c.avc_enable = v != 0.0,
            WritePoint::EStop => {
                for u in &mut self.units {
                    u.cmd_sent_at = None;
                }
                self.commanded_run = Some(false);
                let c = &mut self.state;
                c.estop_active = true;
                c.protect_latched = true;
                c.protect_code |= protect_code::ESTOP;
                c.run_state = RunState::Stopping;
                self.run_flow = RunFlow::Stopping {
                    deadline: now + Duration::from_millis(self.config.run_timeout_ms),
                };
                self.state.cmd_last_status = CmdStatus::Executing;
                self.cmd_deadline = Some(now + Duration::from_millis(self.config.run_timeout_ms));
            }
            WritePoint::FaultReset => {
                c.estop_active = false;
                c.protect_latched = false;
                c.protect_code &= !(protect_code::ESTOP | protect_code::UNIT_FAULT);
                for u in &mut self.units {
                    u.fault_latched = false;
                    u.cmd_sent_at = None;
                }
                self.reset_pending = true;
                if c.run_state == RunState::Fault {
                    c.run_state = RunState::Stopped;
                }
            }
            WritePoint::RunCmd => {
                for u in &mut self.units {
                    u.cmd_sent_at = None;
                    // 人工启停优先于自动待机。
                    u.standby_by_emu = false;
                    u.waking_since = None;
                    u.zero_since = None;
                }
                let deadline = now + Duration::from_millis(self.config.run_timeout_ms);
                self.commanded_run = Some(v == 1.0);
                let c = &mut self.state;
                if v == 1.0 {
                    c.run_state = RunState::Starting;
                    self.run_flow = RunFlow::Starting { deadline };
                } else {
                    c.run_state = RunState::Stopping;
                    self.run_flow = RunFlow::Stopping { deadline };
                }
                self.state.cmd_last_status = CmdStatus::Executing;
                self.cmd_deadline = Some(deadline);
            }
            WritePoint::GridModeCmd => {
                for u in &mut self.units {
                    u.grid_sent_at = None;
                }
                let deadline = now + Duration::from_millis(self.config.grid_switch_timeout_ms);
                self.grid_flow = Some(GridFlow {
                    off_grid: v == 1.0,
                    deadline,
                });
                let c = &mut self.state;
                c.grid_switch_state = GridSwitchState::Switching;
                c.cmd_last_status = CmdStatus::Executing;
                self.cmd_deadline = Some(deadline);
            }
            // 入口已拒绝的点：不应到达这里，保险起见标记为不支持。
            _ => {
                c.cmd_last_status = CmdStatus::Failed;
                c.cmd_last_error = cmd_error::UNSUPPORTED;
            }
        }
    }

    fn mark_remote(&mut self, now: Instant) {
        if self.state.authority == Authority::Remote {
            self.remote_refreshed = Some(now);
        }
    }

    /// 功率类给定：执行中，等待单元回读确认。
    fn expect_power(&mut self, now: Instant) {
        self.state.cmd_last_status = CmdStatus::Executing;
        self.cmd_deadline = Some(now + Duration::from_millis(self.config.confirm_timeout_ms));
        // 新给定立即生效，不等功率调节周期。
        self.last_alloc = None;
        for u in &mut self.units {
            u.confirm_failed = false;
        }
    }

    /// 执行前检查未通过的写入：记录为失败，不改变任何状态。
    pub fn reject(&mut self, cmd_id: u32, point: WritePoint, code: u32, _now: Instant) {
        let c = &mut self.state;
        c.cmd_last_id = cmd_id;
        c.cmd_last_point = point.id();
        c.cmd_last_status = CmdStatus::Failed;
        c.cmd_last_error = code;
    }

    /// 直接设置最近命令的结果。用于 EMU 重启：命令由运行时处理，结果要跨实例保留。
    pub fn seed_command(&mut self, cmd_id: u32, point: WritePoint, status: CmdStatus) {
        let c = &mut self.state;
        c.cmd_last_id = cmd_id;
        c.cmd_last_point = point.id();
        c.cmd_last_status = status;
        c.cmd_last_error = cmd_error::NONE;
        self.cmd_deadline = None;
    }

    pub fn bump_heartbeat(&mut self) -> u32 {
        self.state.heartbeat = self.state.heartbeat.wrapping_add(1);
        self.state.heartbeat
    }

    /// 运行时回报某个单元的下发结果。
    pub fn on_dispatch(&mut self, unit: usize, result: DispatchResult) {
        if result == DispatchResult::Failed {
            self.state.cmd_dropped = self.state.cmd_dropped.saturating_add(1);
            if let Some(u) = self.units.get_mut(unit) {
                // 让下个周期重新下发。
                u.p_sent = None;
                u.q_sent = None;
                u.p_pending = None;
                u.q_pending = None;
            }
            if self.state.cmd_last_status == CmdStatus::Executing {
                self.state.cmd_last_status = CmdStatus::Failed;
                self.state.cmd_last_error = cmd_error::DISPATCH_FAILED;
                self.cmd_deadline = None;
            }
        }
    }

    /// 推进一次控制周期：更新状态并返回需要下发的动作。
    pub fn step(&mut self, station: &mut StationState, now: Instant) -> Vec<(usize, Dispatch)> {
        self.update_unit_faults(station);
        self.update_unit_blocks(station);
        self.update_grid_mode(station);
        self.update_safe_zero(station, now);
        let mut out = Vec::new();
        self.step_run_flow(station, now, &mut out);
        self.step_grid_flow(station, now, &mut out);
        self.allocate_and_execute(station, now, &mut out);
        self.update_cmd_status(now);
        station.control = self.state.clone();
        out
    }

    fn update_unit_faults(&mut self, station: &StationState) {
        let mut any = false;
        for (exec, u) in self.units.iter_mut().zip(&station.units) {
            if u.health == Health::Faulted {
                exec.fault_latched = true;
            }
            any |= exec.fault_latched;
        }
        if any {
            self.state.protect_code |= protect_code::UNIT_FAULT;
        } else {
            self.state.protect_code &= !protect_code::UNIT_FAULT;
        }
        // 单台故障由其余单元接管，不锁住全站；只有急停或全部单元故障才算站级保护锁存。
        self.state.protect_latched =
            self.state.estop_active || self.units.iter().all(|u| u.fault_latched);
    }

    /// 禁充/禁放：2 级告警、BMS 数据不可用、单体电压/温度越限（带回差）。
    /// 3 级告警在采样时已归为单元故障，走故障锁存。
    fn update_unit_blocks(&mut self, station: &mut StationState) {
        let pr = &self.config.protect;
        let (mut any_chg, mut any_dis) = (false, false);
        for ((cfg, exec), u) in self
            .config
            .units
            .iter()
            .zip(self.units.iter_mut())
            .zip(station.units.iter_mut())
        {
            let (mut chg, mut dis) = (false, false);
            let mut why = Vec::new();
            for a in cfg.points.alarms.iter().filter(|a| a.level == 2) {
                if u.alarms.contains(&a.name) {
                    let (c, d) = a.blocks();
                    chg |= c;
                    dis |= d;
                    why.push(a.name.clone());
                }
            }
            if let Some(bms) = &u.bms {
                if !bms.available {
                    chg = true;
                    dis = true;
                    why.push(match bms.reason.as_deref() {
                        Some(r) => format!("BMS 数据不可用：{r}"),
                        None => "BMS 数据不可用".into(),
                    });
                } else {
                    let h = pr.cell_v_hysteresis;
                    if let (Some(lim), Some(v)) = (pr.cell_v_min, bms.cell_v_min) {
                        exec.cell_v_low = if exec.cell_v_low {
                            v < lim + h
                        } else {
                            v <= lim
                        };
                    }
                    if let (Some(lim), Some(v)) = (pr.cell_v_max, bms.cell_v_max) {
                        exec.cell_v_high = if exec.cell_v_high {
                            v > lim - h
                        } else {
                            v >= lim
                        };
                    }
                    let h = pr.cell_t_hysteresis;
                    if let (Some(lim), Some(t)) = (pr.cell_t_max, bms.cell_t_max) {
                        exec.cell_t_high = if exec.cell_t_high {
                            t > lim - h
                        } else {
                            t >= lim
                        };
                    }
                    if let (Some(lim), Some(t)) = (pr.cell_t_min_chg, bms.cell_t_min) {
                        exec.cell_t_low = if exec.cell_t_low {
                            t < lim + h
                        } else {
                            t <= lim
                        };
                    }
                    if exec.cell_v_low {
                        dis = true;
                        why.push("单体欠压".into());
                    }
                    if exec.cell_v_high {
                        chg = true;
                        why.push("单体过压".into());
                    }
                    if exec.cell_t_high {
                        chg = true;
                        dis = true;
                        why.push("单体过温".into());
                    }
                    if exec.cell_t_low {
                        chg = true;
                        why.push("单体低温禁充".into());
                    }
                }
            }
            u.chg_blocked = chg;
            u.dis_blocked = dis;
            u.block_reasons = why;
            any_chg |= chg;
            any_dis |= dis;
        }
        let c = &mut self.state;
        for (on, bit) in [
            (any_chg, protect_code::CHARGE_BLOCKED),
            (any_dis, protect_code::DISCHARGE_BLOCKED),
        ] {
            if on {
                c.protect_code |= bit;
            } else {
                c.protect_code &= !bit;
            }
        }
    }

    /// 上游失联：并网点数据失效（配置了并网点时），或远程给定超时。
    fn update_safe_zero(&mut self, station: &StationState, now: Instant) {
        let c = &mut self.state;
        let grid_lost = station.grid.as_ref().is_some_and(|g| !g.fresh);
        let remote_timeout = c.authority == Authority::Remote
            && c.mode == ControlMode::Manual
            && (c.agc_enable || c.avc_enable)
            && self.remote_refreshed.is_some_and(|t| {
                now.saturating_duration_since(t)
                    > Duration::from_millis(self.config.remote_setpoint_timeout_ms)
            });
        if remote_timeout {
            // 远程给定失效：有功、无功回退为 0（功率因数回退为 1.0）。
            c.p_set = 0.0;
            c.q_set = 0.0;
            c.pf_set = 1.0;
        }
        set_bit(&mut c.protect_code, protect_code::GRID_LOST, grid_lost);
        set_bit(
            &mut c.protect_code,
            protect_code::REMOTE_TIMEOUT,
            remote_timeout,
        );
        let active = grid_lost || remote_timeout;
        match (active, self.safe_zero_since) {
            (true, None) => {
                self.safe_zero_since = Some(now);
                tracing::warn!(grid_lost, remote_timeout, "进入安全清零态");
            }
            (false, Some(_)) => {
                self.safe_zero_since = None;
                self.safe_zero_stopped = false;
                tracing::info!("退出安全清零态");
            }
            _ => {}
        }
        c.safe_zero_active = active;
        c.safe_zero_remaining_s = match self.safe_zero_since {
            Some(since) => {
                let limit = Duration::from_millis(self.config.safe_zero_timeout_ms);
                limit
                    .saturating_sub(now.saturating_duration_since(since))
                    .as_secs() as u32
            }
            None => 0,
        };
    }

    fn step_run_flow(
        &mut self,
        station: &StationState,
        now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) {
        // 安全清零超时：停机一次。
        if let Some(since) = self.safe_zero_since
            && !self.safe_zero_stopped
            && now.saturating_duration_since(since)
                >= Duration::from_millis(self.config.safe_zero_timeout_ms)
        {
            self.safe_zero_stopped = true;
            tracing::warn!("安全清零超时，下发停机");
            // 停机后不自动恢复运行，需要重新下发启动命令。
            self.commanded_run = Some(false);
            for u in &mut self.units {
                u.cmd_sent_at = None;
                u.standby_by_emu = false;
                u.waking_since = None;
            }
            self.state.run_state = RunState::Stopping;
            self.run_flow = RunFlow::Stopping {
                deadline: now + Duration::from_millis(self.config.run_timeout_ms),
            };
        }
        if self.reset_pending {
            self.reset_pending = false;
            self.send_cmd(station, Cmd::Reset, now, out);
        }
        match self.run_flow.clone() {
            RunFlow::Idle => {
                self.state.run_state = if self.state.estop_active {
                    RunState::Stopped
                } else if self.state.protect_latched {
                    RunState::Fault
                } else {
                    let standby: Vec<bool> = self.units.iter().map(|u| u.standby_by_emu).collect();
                    derived_run_state(station, self.commanded_run, &standby)
                };
            }
            RunFlow::Starting { deadline } => {
                self.send_cmd(station, Cmd::Start, now, out);
                let (confirmable, done) = run_feedback(&self.config.units, station, true);
                if confirmable == 0 {
                    // 没有任何单元能回报运行状态：命令已下发，结果未知。
                    self.finish_run(RunState::Running, CmdStatus::Unknown);
                } else if done == confirmable {
                    self.finish_run(RunState::Running, CmdStatus::Confirmed);
                } else if now >= deadline {
                    let (rs, st) = if done > 0 {
                        (RunState::Running, CmdStatus::PartialSuccess)
                    } else {
                        (RunState::Stopped, CmdStatus::Failed)
                    };
                    self.finish_run(rs, st);
                    self.set_error(cmd_error::EXEC_TIMEOUT);
                }
            }
            RunFlow::Stopping { deadline } => {
                let cmd = if self.state.estop_active {
                    Cmd::EStop
                } else {
                    Cmd::Stop
                };
                self.send_cmd(station, cmd, now, out);
                let (confirmable, done) = run_feedback(&self.config.units, station, false);
                if confirmable == 0 {
                    self.finish_run(RunState::Stopped, CmdStatus::Unknown);
                } else if done == confirmable {
                    self.finish_run(RunState::Stopped, CmdStatus::Confirmed);
                } else if now >= deadline {
                    let st = if done > 0 {
                        CmdStatus::PartialSuccess
                    } else {
                        CmdStatus::Failed
                    };
                    self.finish_run(RunState::Stopped, st);
                    self.set_error(cmd_error::EXEC_TIMEOUT);
                }
            }
        }
    }

    fn set_error(&mut self, code: u32) {
        let is_run_cmd = matches!(
            WritePoint::from_id(self.state.cmd_last_point),
            Some(WritePoint::RunCmd | WritePoint::EStop)
        );
        if is_run_cmd {
            self.state.cmd_last_error = code;
        }
    }

    fn finish_run(&mut self, run_state: RunState, status: CmdStatus) {
        self.run_flow = RunFlow::Idle;
        self.state.run_state = run_state;
        let is_run_cmd = matches!(
            WritePoint::from_id(self.state.cmd_last_point),
            Some(WritePoint::RunCmd | WritePoint::EStop)
        );
        if is_run_cmd && self.state.cmd_last_status == CmdStatus::Executing {
            self.state.cmd_last_status = status;
            self.cmd_deadline = None;
        }
    }

    /// 下发启停/急停/复位脉冲。每个单元在流程期间最多每个重写间隔发一次，
    /// 已到达目标状态的单元不再发。
    fn send_cmd(
        &mut self,
        station: &StationState,
        cmd: Cmd,
        now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) {
        for (i, (cfg, u)) in self.config.units.iter().zip(&station.units).enumerate() {
            if !matches!(u.health, Health::Online | Health::Faulted) {
                continue;
            }
            let pts = &cfg.points;
            let (binding, reached) = match cmd {
                Cmd::Start => (pts.run_cmd.as_ref(), u.running == Some(true)),
                Cmd::Stop => (pts.stop_cmd.as_ref(), u.running == Some(false)),
                Cmd::EStop => (
                    pts.estop_cmd.as_ref().or(pts.stop_cmd.as_ref()),
                    u.running == Some(false),
                ),
                Cmd::Reset => (pts.reset_cmd.as_ref(), u.health != Health::Faulted),
            };
            let Some(binding) = binding else { continue };
            if reached {
                continue;
            }
            // 启动不发给故障单元。
            if cmd == Cmd::Start && (u.health == Health::Faulted || self.units[i].fault_latched) {
                continue;
            }
            let exec = &mut self.units[i];
            if exec
                .cmd_sent_at
                .is_some_and(|t| now.saturating_duration_since(t) < self.refresh)
            {
                continue;
            }
            exec.cmd_sent_at = Some(now);
            out.push((
                i,
                Dispatch {
                    device: cfg.device.clone(),
                    points: vec![DownDataPoint::by_key(binding.key.clone(), Val::U8(1))],
                },
            ));
        }
    }

    /// 可参与功率分配的单元：在线、有有功控制能力、未锁存故障。
    fn controllable<'a>(
        &'a self,
        station: &'a StationState,
    ) -> impl Iterator<Item = (usize, &'a UnitConfig)> + 'a {
        self.config
            .units
            .iter()
            .enumerate()
            .filter(move |(i, cfg)| {
                let u = &station.units[*i];
                u.health == Health::Online
                    && cfg.capabilities.p_ctrl
                    && !self.units[*i].fault_latched
                    // 已知停机的单元不分配；没有运行状态点的单元视为可分配。
                    && u.running != Some(false)
            })
    }

    /// 站级有功、无功目标（kW/kvar，放电为正、感性为正）。
    fn station_target(&self) -> (f64, f64) {
        let c = &self.state;
        let zero = c.safe_zero_active
            || c.protect_latched
            || c.estop_active
            || matches!(c.run_state, RunState::Stopping | RunState::Stopped)
            || self.commanded_run == Some(false)
            || c.off_grid == Some(true)
            || c.run_mode != RunMode::ConstantPower;
        if zero {
            return (0.0, 0.0);
        }
        let p = if c.mode == ControlMode::Auto {
            self.plan.as_ref().map_or(0.0, |p| p.p)
        } else {
            c.p_set
        };
        let q = match c.q_mode {
            QMode::ReactivePower => c.q_set,
            QMode::PowerFactor => pf_to_q(p, c.pf_set),
        };
        (p, q)
    }

    /// AGC/AVC 起作用：已投入、远程控制权、手动模式，且远程给定未超时。
    fn update_remote_active(&mut self, now: Instant) {
        let timeout = Duration::from_millis(self.config.remote_setpoint_timeout_ms);
        let fresh =
            |t: Option<Instant>| t.is_some_and(|t| now.saturating_duration_since(t) <= timeout);
        let c = &mut self.state;
        let remote = c.authority == Authority::Remote
            && c.mode == ControlMode::Manual
            && !c.safe_zero_active
            && !c.protect_latched
            && c.run_mode == RunMode::ConstantPower;
        c.agc_active = remote && c.agc_enable && fresh(self.agc_refreshed);
        c.avc_active = remote && c.avc_enable && fresh(self.avc_refreshed);
    }

    /// 站级爬坡：常规调节按功率调节速率（kW/s）逼近目标。保护、急停、安全清零，以及停机等
    /// 强制归零立即执行，不受爬坡限制。
    fn ramp_target(&mut self, goal: f64, now: Instant) -> f64 {
        let c = &self.state;
        let immediate =
            c.safe_zero_active || c.protect_latched || c.estop_active || self.forced_zero();
        let dt = self
            .ramped_at
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.ramped_at = Some(now);
        let next = if immediate {
            goal
        } else {
            crate::allocate::ramp(self.ramped_p, goal, c.power_ramp, dt)
        };
        self.ramp_moved = (next - self.ramped_p).abs() > 1e-9;
        self.ramped_p = next;
        self.ramped_p
    }

    /// 目标被强制为 0（停机、非恒功率），而不是给定为 0。
    fn forced_zero(&self) -> bool {
        let c = &self.state;
        matches!(c.run_state, RunState::Stopping | RunState::Stopped)
            || self.commanded_run == Some(false)
            || c.off_grid == Some(true)
            || c.run_mode != RunMode::ConstantPower
    }

    /// 站并离网状态：在线与故障单元回报的多数；一样多时按离网处理（偏保守）。
    fn update_grid_mode(&mut self, station: &StationState) {
        let vals: Vec<bool> = station
            .units
            .iter()
            .filter(|u| matches!(u.health, Health::Online | Health::Faulted))
            .filter_map(|u| u.off_grid)
            .collect();
        let off = vals.iter().filter(|v| **v).count();
        let on = vals.len() - off;
        let c = &mut self.state;
        c.off_grid = (!vals.is_empty()).then_some(off >= on);
        c.grid_mode_mismatch = off > 0 && on > 0;
    }

    /// 并离网切换：由 PCS 自行完成，EMU 只下发命令、暂停分配并等待各单元状态到位。
    fn step_grid_flow(
        &mut self,
        station: &StationState,
        now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) {
        let Some(flow) = self.grid_flow else { return };
        let (mut confirmable, mut done, mut lacking) = (0, 0, 0);
        for (i, (cfg, u)) in self.config.units.iter().zip(&station.units).enumerate() {
            if !matches!(u.health, Health::Online | Health::Faulted) {
                continue;
            }
            let Some(b) = &cfg.points.grid_mode_cmd else {
                lacking += 1;
                continue;
            };
            let reached = u.off_grid == Some(flow.off_grid);
            if cfg.points.grid_mode.is_some() {
                confirmable += 1;
                done += reached as usize;
            }
            let exec = &mut self.units[i];
            if reached
                || exec
                    .grid_sent_at
                    .is_some_and(|t| now.saturating_duration_since(t) < self.refresh)
            {
                continue;
            }
            exec.grid_sent_at = Some(now);
            out.push((
                i,
                Dispatch {
                    device: cfg.device.clone(),
                    points: vec![DownDataPoint::by_key(
                        b.key.clone(),
                        Val::F64(b.encode(flow.off_grid)),
                    )],
                },
            ));
        }
        let finish = |me: &mut Self, state: GridSwitchState, status: CmdStatus, err: u32| {
            me.grid_flow = None;
            me.state.grid_switch_state = state;
            if WritePoint::from_id(me.state.cmd_last_point) == Some(WritePoint::GridModeCmd)
                && me.state.cmd_last_status == CmdStatus::Executing
            {
                me.state.cmd_last_status = status;
                me.state.cmd_last_error = err;
                me.cmd_deadline = None;
            }
        };
        if confirmable == 0 {
            // 没有单元能回报并离网状态：命令已下发，结果未知。
            finish(
                self,
                GridSwitchState::Idle,
                CmdStatus::Unknown,
                cmd_error::NONE,
            );
        } else if done == confirmable {
            let status = if lacking > 0 {
                CmdStatus::PartialSuccess
            } else {
                CmdStatus::Confirmed
            };
            finish(self, GridSwitchState::Success, status, cmd_error::NONE);
        } else if now >= flow.deadline {
            let status = if done > 0 {
                CmdStatus::PartialSuccess
            } else {
                CmdStatus::Failed
            };
            finish(
                self,
                GridSwitchState::Failed,
                status,
                cmd_error::EXEC_TIMEOUT,
            );
        }
    }

    /// 向单个单元下发一次脉冲命令（写 1）。重发由调用方用各自的状态控制
    /// （待机看 `standby_by_emu`，唤醒看 `waking_since`），互不影响。
    fn pulse(
        &mut self,
        i: usize,
        key: String,
        _now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) -> bool {
        out.push((
            i,
            Dispatch {
                device: self.config.units[i].device.clone(),
                points: vec![DownDataPoint::by_key(key, Val::U8(1))],
            },
        ));
        true
    }

    /// 自动待机与唤醒。见 `docs/emu-points.md` §7.8。
    fn step_standby(
        &mut self,
        station: &StationState,
        plan: &AllocView<'_>,
        now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) {
        let AllocView {
            inputs,
            p_alloc,
            q_alloc,
            p_target,
        } = *plan;
        let n = self.config.units.len();
        let run_timeout = Duration::from_millis(self.config.run_timeout_ms);
        // 状态整理：重新运行的单元清除待机标记；唤醒超时的单元允许稍后重试。
        for i in 0..n {
            let u = &station.units[i];
            let exec = &mut self.units[i];
            // 重新运行：唤醒成功，或待机命令下发后超时仍在运行（待机失败）。
            // 待机命令刚下发时设备还没停下来，留出 run_timeout 的宽限。
            let standby_settling = exec
                .standby_sent_at
                .is_some_and(|t| now.saturating_duration_since(t) < run_timeout);
            if u.running == Some(true) && (exec.waking_since.is_some() || !standby_settling) {
                if exec.standby_by_emu && exec.waking_since.is_none() {
                    tracing::warn!(unit = %self.config.units[i].id, "待机命令下发后单元仍在运行");
                }
                exec.standby_by_emu = false;
                exec.waking_since = None;
            }
            if exec
                .waking_since
                .is_some_and(|t| now.saturating_duration_since(t) >= run_timeout)
            {
                tracing::warn!(unit = %self.config.units[i].id, "唤醒超时");
                exec.waking_since = None;
            }
            if u.health != Health::Online {
                exec.zero_since = None;
            }
        }
        let c = &self.state;
        let station_ok = self.grid_flow.is_none()
            && matches!(self.run_flow, RunFlow::Idle)
            && !c.safe_zero_active
            && !c.protect_latched
            && !self.forced_zero();
        let standby_enable = c.standby_enable;
        // 一次调频、防逆流需要随时能出力，保留一台运行；没有关口电表时它们不会动作，无需保留。
        let keep_one = (c.pfr_enable || c.antireflux_enable) && station.grid.is_some();
        let standby_ids: Vec<usize> = (0..n).filter(|&i| self.units[i].standby_by_emu).collect();

        if !station_ok {
            for u in &mut self.units {
                u.zero_since = None;
            }
        } else if !standby_enable {
            // 关闭自动待机：唤醒全部由 EMU 待机的单元。
            for i in standby_ids {
                if self.units[i].waking_since.is_none()
                    && let Some(b) = self.config.units[i].points.run_cmd.clone()
                    && self.pulse(i, b.key, now, out)
                {
                    self.units[i].waking_since = Some(now);
                }
            }
        } else {
            let discharging = p_target >= 0.0;
            let cap = |u: &UnitInput| if discharging { u.dis } else { u.chg };
            // 唤醒：目标超过在运单元容量的 EFFICIENT_MAX_LOAD 时，按容量从大到小唤醒。
            let required = p_target.abs() / crate::allocate::EFFICIENT_MAX_LOAD;
            let mut have: f64 = inputs.iter().filter(|u| u.eligible).map(cap).sum::<f64>()
                + standby_ids
                    .iter()
                    .filter(|&&i| self.units[i].waking_since.is_some())
                    .map(|&i| cap(&inputs[i]))
                    .sum::<f64>();
            let mut sleepers: Vec<usize> = standby_ids
                .iter()
                .copied()
                .filter(|&i| {
                    self.units[i].waking_since.is_none()
                        && matches!(station.units[i].health, Health::Online)
                })
                .collect();
            sleepers.sort_by(|&a, &b| cap(&inputs[b]).total_cmp(&cap(&inputs[a])));
            for i in sleepers {
                if have >= required - 1e-9 {
                    break;
                }
                if let Some(b) = self.config.units[i].points.run_cmd.clone()
                    && self.pulse(i, b.key, now, out)
                {
                    self.units[i].waking_since = Some(now);
                    have += cap(&inputs[i]);
                }
            }

            // 待机：分配为 0 持续 hold 时长。投入一次调频或防逆流时至少保留一台运行。
            let hold = Duration::from_millis(self.config.standby_hold_ms);
            let mut running = inputs.iter().filter(|u| u.eligible).count();
            for i in 0..n {
                let cfg = &self.config.units[i];
                let pts = &cfg.points;
                let capable =
                    pts.standby_cmd.is_some() && pts.run_cmd.is_some() && pts.run_state.is_some();
                let idle = !self.units[i].standby_by_emu
                    && inputs[i].eligible
                    && p_alloc[i].abs() < 1e-9
                    && q_alloc[i].abs() < 1e-9
                    && station.units[i].running == Some(true);
                if !(capable && idle) {
                    self.units[i].zero_since = None;
                    continue;
                }
                let since = *self.units[i].zero_since.get_or_insert(now);
                if now.saturating_duration_since(since) < hold || (keep_one && running <= 1) {
                    continue;
                }
                let key = pts.standby_cmd.as_ref().unwrap().key.clone();
                if self.pulse(i, key, now, out) {
                    let exec = &mut self.units[i];
                    exec.standby_by_emu = true;
                    exec.standby_sent_at = Some(now);
                    exec.zero_since = None;
                    running -= 1;
                }
            }
        }
        self.state.standby_units = self.units.iter().filter(|u| u.standby_by_emu).count() as u32;
    }

    /// 更新规划层输入（电价表、计划曲线）。
    pub fn set_schedule(
        &mut self,
        tariff: crate::schedule::Tariff,
        curves: Vec<crate::schedule::PlanCurve>,
    ) {
        self.tariff = tariff;
        self.curves = curves;
    }

    /// 提供本地时间。规划层（计划曲线、削峰填谷）需要它；不提供时自动模式按待机处理。
    pub fn set_wall_clock(&mut self, now: chrono::NaiveDateTime) {
        self.wall = Some(now);
    }

    /// 跨重启保持的参数快照。
    pub fn persisted(&self) -> crate::store::Persisted {
        crate::store::Persisted::from_state(&self.state)
    }

    /// 启动时恢复保存的参数。只在第一个周期前调用。
    pub fn restore(&mut self, p: &crate::store::Persisted) {
        p.apply(&mut self.state);
    }

    /// 规划层：自动模式下计算基准有功。
    fn run_planner(&mut self, station: &StationState) {
        let c = &mut self.state;
        if c.mode != ControlMode::Auto {
            self.plan = None;
            c.plan_p = None;
            c.plan_source = 0;
            return;
        }
        let grid = station
            .grid
            .as_ref()
            .filter(|g| g.fresh && g.sign_confirmed);
        let plan = match self.wall {
            Some(now) => crate::planner::plan(&crate::planner::PlanInput {
                strategy: c.auto_strategy,
                now,
                curves: &self.curves,
                tariff: &self.tariff,
                peak_shaving: &self.config.peak_shaving,
                rated_kw: self.rated_kw,
                demand_limit: c.demand_limit,
                grid_p: grid.and_then(|g| g.p),
                station_p: station.totals.p,
            }),
            None => crate::planner::Plan {
                p: 0.0,
                source: crate::planner::PlanSource::Idle,
            },
        };
        c.plan_p = Some(plan.p);
        c.plan_source = plan.source.code();
        self.plan = Some(plan);
    }

    /// 需量约束：充电不能使并网点取电超过需量上限。与防逆流一样，只在并网点新采样时更新。
    fn apply_demand_cap(&mut self, station: &StationState, p: f64) -> f64 {
        self.state.demand_derate = None;
        let Some(g) = station
            .grid
            .as_ref()
            .filter(|g| g.fresh && g.sign_confirmed)
        else {
            return p;
        };
        let Some(min_p) = crate::planner::demand_cap(
            self.state.demand_limit,
            g.p,
            station.totals.p.or(Some(self.ramped_p)),
        ) else {
            return p;
        };
        if p < min_p {
            self.state.demand_derate = Some(min_p - p);
            min_p
        } else {
            self.state.demand_derate = Some(0.0);
            p
        }
    }

    /// 并网点功能是否可用：恒功率、运行、无保护、并网点数据新鲜且符号已确认。
    /// 符号未确认时宁可不动作，也不能按错误方向调节。
    fn grid_functions_usable(&self, station: &StationState) -> Option<(f64, Option<f64>)> {
        if self.forced_zero() || self.state.safe_zero_active || self.state.protect_latched {
            return None;
        }
        let g = station.grid.as_ref()?;
        if !(g.fresh && g.sign_confirmed) {
            return None;
        }
        Some((g.p?, g.freq))
    }

    /// 在爬坡后的基准有功上叠加一次调频，再按防逆流钳位。返回最终站有功目标。
    ///
    /// 优先级：防逆流 > 一次调频 > 基准（手动给定或 AGC）。一次调频与防逆流不受爬坡限制。
    fn apply_grid_functions(&mut self, station: &StationState, base_p: f64) -> f64 {
        let c = &mut self.state;
        c.pfr_active = false;
        c.antireflux_active = false;
        c.pfr_delta = None;
        c.antireflux_derate = None;
        c.antireflux_margin = None;
        let Some((grid_p, freq)) = self.grid_functions_usable(station) else {
            self.antireflux_hold = None;
            return base_p;
        };
        let c = &mut self.state;
        let mut p = base_p;

        if c.pfr_enable
            && let Some(f) = freq
        {
            let d = crate::grid::pfr_delta(f, self.rated_kw, &self.config.pfr);
            c.pfr_delta = Some(d);
            c.pfr_active = d != 0.0;
            p += d;
        }

        if c.antireflux_enable {
            let ar = &self.config.antireflux;
            let fixed = ar.margin_kw.unwrap_or(self.rated_kw * 0.01);
            let rate = ar.load_rate_kw_s.unwrap_or(self.rated_kw * 0.05);
            // 数据滞后：并网点采集周期（实测最大值优先）+ 一个控制周期。
            let link = self
                .config
                .grid
                .as_ref()
                .and_then(|g| station.link(&g.device))
                .map(|l| {
                    if l.samples > 0 {
                        l.max_ms
                    } else {
                        l.mean_ms.unwrap_or(0.0)
                    }
                })
                .unwrap_or(0.0);
            let lag_s = (link + self.config.sample_interval_ms as f64) / 1000.0;
            let margin = crate::grid::antireflux_margin(fixed, rate, lag_s);
            c.antireflux_margin = Some(margin);
            // 只在并网点有新采样时重新计算上限，其余周期保持。并网点电表通常比控制周期慢
            // （0.5–2 s 对 200 ms）：若每个周期都用同一个旧的送电读数、配合已经更新的储能
            // 出力重算，会把同一份逆流反复扣减，造成过调和振荡。
            let seq = self
                .config
                .grid
                .as_ref()
                .and_then(|g| station.link(&g.device))
                .map_or(0, |l| l.samples + l.mean_ms.is_some() as u64);
            let max_p = match self.antireflux_hold {
                Some((s, max)) if s == seq => max,
                _ => {
                    // 当前站实际有功：采样汇总（含故障单元出力）；缺失时用当前设定。
                    let station_p = station.totals.p.unwrap_or(self.ramped_p);
                    let max = crate::grid::antireflux_max_p(
                        station_p,
                        grid_p,
                        c.antireflux_limit,
                        margin,
                    );
                    self.antireflux_hold = Some((seq, max));
                    max
                }
            };
            let c = &mut self.state;
            if p > max_p {
                c.antireflux_derate = Some(p - max_p);
                c.antireflux_active = true;
                p = max_p;
            } else {
                c.antireflux_derate = Some(0.0);
            }
        }
        p
    }

    fn allocate_and_execute(
        &mut self,
        station: &mut StationState,
        now: Instant,
        out: &mut Vec<(usize, Dispatch)>,
    ) {
        self.run_planner(station);
        let (p_goal, q_target) = self.station_target();
        let p_base = self.ramp_target(p_goal, now);
        let ramping = (p_base - p_goal).abs() > 1e-9 || self.ramp_moved;
        let p_capped = if self.grid_functions_usable(station).is_some() {
            self.apply_demand_cap(station, p_base)
        } else {
            self.state.demand_derate = None;
            p_base
        };
        let p_target = self.apply_grid_functions(station, p_capped);
        let grid_moved = (p_target - p_base).abs() > 1e-9;
        self.update_remote_active(now);
        let c = &self.state;
        let params = BalanceParams {
            bits: c.soc_balance_ctrl,
            soc_deadband: c.soc_balance_deadband,
            trickle_chg_soc: c.trickle_chg_soc,
            trickle_dis_soc: c.trickle_dis_soc,
            soc_min: c.soc_min,
            soc_max: c.soc_max,
        };

        // 每个单元的分配输入：可用范围叠加额定、能力与 SOC 保护，再叠加涓流。
        let ids: Vec<usize> = self.controllable(station).map(|(i, _)| i).collect();
        let mut inputs: Vec<UnitInput> = self
            .config
            .units
            .iter()
            .zip(&station.units)
            .enumerate()
            .map(|(i, (cfg, u))| {
                let rated = cfg.p_rated_kw;
                let mut dis = u.p_max_dis.unwrap_or(rated).clamp(0.0, rated);
                let mut chg = u.p_max_chg.unwrap_or(rated).abs().min(rated);
                if !cfg.capabilities.discharge {
                    dis = 0.0;
                }
                if !cfg.capabilities.charge {
                    chg = 0.0;
                }
                if let Some(soc) = u.soc {
                    if soc <= params.soc_min {
                        dis = 0.0;
                    }
                    if soc >= params.soc_max {
                        chg = 0.0;
                    }
                }
                if u.dis_blocked {
                    dis = 0.0;
                }
                if u.chg_blocked {
                    chg = 0.0;
                }
                UnitInput {
                    eligible: ids.contains(&i),
                    dis,
                    chg,
                    soc: u.soc,
                    soh: u.soh,
                    rated,
                }
            })
            .collect();
        apply_trickle(&mut inputs, &params);

        let mut p_alloc = allocate_p(p_target, &inputs, &params);
        let s_caps: Vec<f64> = self
            .config
            .units
            .iter()
            .enumerate()
            .map(|(i, cfg)| {
                if ids.contains(&i) && cfg.capabilities.q_ctrl {
                    cfg.s_rated_kva.unwrap_or(cfg.p_rated_kw)
                } else {
                    0.0
                }
            })
            .collect();
        let mut q = match self.state.pq_priority {
            PqPriority::ActiveFirst => allocate_q(q_target, &p_alloc.alloc, &s_caps, false),
            PqPriority::ReactiveFirst => {
                let q = allocate_q(q_target, &p_alloc.alloc, &s_caps, true);
                p_alloc.unallocated += shrink_p_for_q(&mut p_alloc.alloc, &q.alloc, &s_caps);
                q
            }
            PqPriority::Proportional => {
                // 有功、无功各自按完整视在功率分配，再对超限的单元同比例缩小。
                let zero = vec![0.0; s_caps.len()];
                let mut q = allocate_q(q_target, &zero, &s_caps, false);
                let (dp, dq) = scale_proportional(&mut p_alloc.alloc, &mut q.alloc, &s_caps);
                p_alloc.unallocated += dp;
                q.unallocated += dq;
                q
            }
        };
        let q_alloc = std::mem::take(&mut q.alloc);
        let q_left = q.unallocated;
        self.step_standby(
            station,
            &AllocView {
                inputs: &inputs,
                p_alloc: &p_alloc.alloc,
                q_alloc: &q_alloc,
                p_target,
            },
            now,
            out,
        );
        // 并离网切换中：暂停分配，保持当前设定（仍周期性重写，保持 PCS 看门狗存活）。
        let hold = self.grid_flow.is_some();

        self.state.target_p = Some(p_alloc.alloc.iter().sum());
        self.state.target_q = Some(q_alloc.iter().sum());
        // 防逆流与一次调频改变的是实际目标，不是未分配：余量只算分配器分不出去的部分。
        self.state.target_p_unallocated = Some(p_alloc.unallocated);
        self.state.target_q_unallocated = Some(q_left);

        // 功率调节周期：只约束常规调节。保护、失联清零，以及单元退出/加入引起的
        // 重新分配都立即执行。
        let membership_changed = ids != self.last_ids;
        self.last_ids = ids.clone();
        // 爬坡途中的每一步都放行：爬坡本身已经限制了变化速率，若再被调节周期挡住，
        // 设备看到的会是周期性的阶跃，爬坡失去意义。调节周期只约束目标不变时的
        // 重新分配（SOC 均衡漂移、容量变化等）。
        // 一次调频与防逆流起作用时同样立即执行。
        let urgent = self.state.safe_zero_active
            || self.state.protect_latched
            || membership_changed
            || ramping
            || grid_moved
            || self.state.antireflux_active
            || self.state.pfr_active;
        let period = Duration::from_secs_f64(self.state.power_period.max(0.0) / 1000.0);
        let allow_regulate = urgent
            || self
                .last_alloc
                .is_none_or(|t| now.saturating_duration_since(t) >= period);

        let deadband = self.state.power_deadband;
        let tol = self.config.confirm_tolerance_kw;
        let confirm = Duration::from_millis(self.config.confirm_timeout_ms);
        let mut regulated = false;

        for (i, cfg) in self.config.units.iter().enumerate() {
            let u = &mut station.units[i];
            let exec = &mut self.units[i];
            let in_alloc = ids.contains(&i);
            // 非可控单元（离线、故障锁存）：若链路可用，设定清零。
            let (p_want, q_want) = if hold {
                (exec.p_sent.unwrap_or(0.0), exec.q_sent.unwrap_or(0.0))
            } else if in_alloc {
                (p_alloc.alloc[i], q_alloc[i])
            } else {
                (0.0, 0.0)
            };
            u.p_alloc = Some(p_want);
            u.q_alloc = cfg.capabilities.q_ctrl.then_some(q_want);

            // 回读确认。爬坡途中的中间值会被下一步取代，其超时不算命令失败；
            // 只有到达最终目标后的确认结果才计入。
            let p_timeout = confirm_pending(&mut exec.p_pending, u.p, tol, now, confirm);
            let q_timeout = confirm_pending(&mut exec.q_pending, u.q, tol, now, confirm);
            if !ramping {
                exec.confirm_failed |= p_timeout || q_timeout;
            }

            let reachable = matches!(u.health, Health::Online | Health::Faulted);
            if !reachable {
                // 离线：不下发；下次恢复时重新下发。
                exec.p_sent = None;
                exec.q_sent = None;
                exec.p_pending = None;
                exec.q_pending = None;
                continue;
            }

            let mut points = Vec::new();
            let refresh_due = exec
                .last_write
                .is_none_or(|t| now.saturating_duration_since(t) >= self.refresh);
            let mut changed = false;
            if let Some(b) = cfg.points.p_set.as_ref()
                && let Some((v, ch)) =
                    decide(exec.p_sent, p_want, deadband, allow_regulate, refresh_due)
            {
                points.push(set_point(b, v));
                exec.p_sent = Some(v);
                // 只有值变化才需要回读确认；周期性重写只是存活信号。
                if ch {
                    exec.p_pending = Some(Pending {
                        value: v,
                        sent_at: now,
                    });
                }
                changed |= ch;
            }
            if cfg.capabilities.q_ctrl
                && let Some(b) = cfg.points.q_set.as_ref()
                && let Some((v, ch)) =
                    decide(exec.q_sent, q_want, deadband, allow_regulate, refresh_due)
            {
                points.push(set_point(b, v));
                exec.q_sent = Some(v);
                if ch {
                    exec.q_pending = Some(Pending {
                        value: v,
                        sent_at: now,
                    });
                }
                changed |= ch;
            }
            if !points.is_empty() {
                exec.last_write = Some(now);
                regulated |= changed;
                out.push((
                    i,
                    Dispatch {
                        device: cfg.device.clone(),
                        points,
                    },
                ));
            }
        }
        if regulated && allow_regulate {
            self.last_alloc = Some(now);
        }
    }

    fn update_cmd_status(&mut self, now: Instant) {
        let goal = self.station_target().0;
        // 本周期刚走完最后一步也算爬坡中：确认超时要从最后一次下发开始计。
        let ramping = (self.ramped_p - goal).abs() > 1e-9 || self.ramp_moved;
        let c = &mut self.state;
        if c.cmd_last_status != CmdStatus::Executing {
            return;
        }
        let is_power = matches!(
            WritePoint::from_id(c.cmd_last_point),
            Some(WritePoint::PSet | WritePoint::QSet | WritePoint::PfSet)
        );
        if !is_power {
            return;
        }
        // 爬坡途中：还没到达最终目标，保持执行中；确认超时从最后一次变化开始计。
        if ramping {
            self.cmd_deadline = Some(now + Duration::from_millis(self.config.confirm_timeout_ms));
            return;
        }
        let pending = self
            .units
            .iter()
            .any(|u| u.p_pending.is_some() || u.q_pending.is_some());
        let failed = self.units.iter().any(|u| u.confirm_failed);
        let timed_out = self.cmd_deadline.is_some_and(|d| now >= d);
        if failed || (pending && timed_out) {
            c.cmd_last_status = CmdStatus::Unknown;
            c.cmd_last_error = cmd_error::CONFIRM_TIMEOUT;
            self.cmd_deadline = None;
        } else if !pending {
            // 全部单元都已回读确认。目标没能全部分配出去时为部分成功或失败。
            let tol = self.config.confirm_tolerance_kw;
            let left = c.target_p_unallocated.unwrap_or(0.0).abs()
                + c.target_q_unallocated.unwrap_or(0.0).abs();
            let placed = c.target_p.unwrap_or(0.0).abs() + c.target_q.unwrap_or(0.0).abs();
            c.cmd_last_status = if left <= tol {
                CmdStatus::Confirmed
            } else if placed > tol {
                CmdStatus::PartialSuccess
            } else {
                CmdStatus::Failed
            };
            self.cmd_deadline = None;
        }
    }

    /// 优雅退出：所有可达单元设定清零；`stop` 时再下发停机。
    pub fn shutdown_actions(
        &mut self,
        station: &StationState,
        stop: bool,
    ) -> Vec<(usize, Dispatch)> {
        let mut out = Vec::new();
        for (i, (cfg, u)) in self.config.units.iter().zip(&station.units).enumerate() {
            if !matches!(u.health, Health::Online | Health::Faulted) {
                continue;
            }
            let mut points = Vec::new();
            if let Some(b) = &cfg.points.p_set {
                points.push(set_point(b, 0.0));
            }
            if cfg.capabilities.q_ctrl
                && let Some(b) = &cfg.points.q_set
            {
                points.push(set_point(b, 0.0));
            }
            if stop && let Some(b) = &cfg.points.stop_cmd {
                points.push(DownDataPoint::by_key(b.key.clone(), Val::U8(1)));
            }
            if !points.is_empty() {
                out.push((
                    i,
                    Dispatch {
                        device: cfg.device.clone(),
                        points,
                    },
                ));
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmd {
    Start,
    Stop,
    EStop,
    Reset,
}

/// 由单元运行状态点归纳站运行状态：任一在线单元运行即为运行；全部已知停机为停机。
fn derived_run_state(
    station: &StationState,
    commanded: Option<bool>,
    standby: &[bool],
) -> RunState {
    // EMU 自动待机的单元在逻辑上仍算运行：站没有停，只是暂时不需要它出力。
    if station
        .units
        .iter()
        .zip(standby)
        .any(|(u, s)| *s && u.health == Health::Online)
    {
        return RunState::Running;
    }
    let online: Vec<_> = station
        .units
        .iter()
        .filter(|u| u.health == Health::Online)
        .collect();
    if online.iter().any(|u| u.running == Some(true)) {
        RunState::Running
    } else if online.iter().any(|u| u.running.is_none()) {
        // 没有反馈的单元：按最近一次启停命令判断；从未下发过时按可调度处理。
        if commanded == Some(false) {
            RunState::Stopped
        } else {
            RunState::Running
        }
    } else {
        RunState::Stopped
    }
}

/// 启停反馈：（能回报运行状态且应响应的单元数，已到达目标的单元数）。
fn run_feedback(cfgs: &[UnitConfig], station: &StationState, start: bool) -> (usize, usize) {
    let mut confirmable = 0;
    let mut done = 0;
    for (cfg, u) in cfgs.iter().zip(&station.units) {
        let has_cmd = if start {
            cfg.points.run_cmd.is_some()
        } else {
            cfg.points.stop_cmd.is_some() || cfg.points.estop_cmd.is_some()
        };
        if !has_cmd || cfg.points.run_state.is_none() {
            continue;
        }
        if start && u.health != Health::Online {
            continue;
        }
        if !matches!(u.health, Health::Online | Health::Faulted) {
            continue;
        }
        confirmable += 1;
        if u.running == Some(start) {
            done += 1;
        }
    }
    (confirmable, done)
}

fn set_bit(code: &mut u32, bit: u32, on: bool) {
    if on {
        *code |= bit;
    } else {
        *code &= !bit;
    }
}

/// 功率因数 → 无功：`Q = |P| × tan(arccos|PF|)`，符号随 PF（感性为正）。
pub fn pf_to_q(p: f64, pf: f64) -> f64 {
    let a = pf.abs().clamp(1e-6, 1.0);
    let q = p.abs() * (1.0 - a * a).sqrt() / a;
    if pf < 0.0 { -q } else { q }
}

fn set_point(b: &Binding, internal: f64) -> DownDataPoint {
    DownDataPoint::by_key(b.key.clone(), Val::F64(device_value(b.invert(internal))))
}

/// 下发值整理：保留 3 位小数（远小于常见设备分辨率，去掉爬坡带来的长尾小数），并把 −0 归为 0。
pub fn device_value(v: f64) -> f64 {
    let r = (v * 1000.0).round() / 1000.0;
    if r == 0.0 { 0.0 } else { r }
}

/// 决定本周期是否下发：
/// - 尚未下发过 → 下发；
/// - 与上次下发值相差超过死区且允许调节 → 下发；
/// - 达到周期性重写时间 → 重写上次的值（保持 PCS 看门狗存活），值不变。
fn decide(
    sent: Option<f64>,
    want: f64,
    deadband: f64,
    allow: bool,
    refresh_due: bool,
) -> Option<(f64, bool)> {
    match sent {
        None => Some((want, true)),
        Some(prev) => {
            let diff = (want - prev).abs();
            // 清零不受死区限制；周期限制由调用方通过 `allow` 控制。
            let zeroing = want == 0.0 && prev != 0.0;
            if (allow || zeroing) && (diff > deadband.max(1e-9) || zeroing) {
                Some((want, true))
            } else if refresh_due {
                Some((prev, false))
            } else {
                None
            }
        }
    }
}

/// 返回 true 表示本次确认超时。
fn confirm_pending(
    pending: &mut Option<Pending>,
    actual: Option<f64>,
    tol: f64,
    now: Instant,
    timeout: Duration,
) -> bool {
    let Some(p) = pending else { return false };
    if actual.is_some_and(|a| (a - p.value).abs() <= tol) {
        *pending = None;
        false
    } else if now.saturating_duration_since(p.sent_at) >= timeout {
        // 超时不重试功率设定（结果未知），只清除等待状态，由命令状态报告 Unknown。
        tracing::warn!(target = p.value, actual = ?actual, "设定值回读确认超时");
        *pending = None;
        true
    } else {
        false
    }
}
