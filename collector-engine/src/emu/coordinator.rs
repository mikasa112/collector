//! # 协调控制（AGC/AVC）
//!
//! 把多个成员（下级控制器，或多台 PCS）合并成一套有功、无功分配系统，由 EMU 统一对外提供
//! 总有功/总无功设定等点位（见 [`crate::emu`] 的点位常量，`EMU点位.md` 有完整列表）。
//! 启用后上游应统一通过这两个点位下发目标，不要再单独对某个成员直接下发
//! （会绕开本策略，也就绕开了下面的许可、保护和重分配）。
//!
//! ## 远方 / 就地
//! 没有独立的"AGC/AVC 投入"开关，协调控制随 EMU 启用随时生效。远方/就地直接复用 EMU
//! 已有的控制源点位（9，[`collector_core::runtime::emu::ControlSource`]）：远方时北向
//! 可写总有功/无功设定；就地时北向写入被拒绝（本地 API、脚本、计划曲线不受影响，这一点
//! 与原北向门禁的语义一致，只是判据从独立的投入/远方状态换成了 EMU 的控制源）。
//!
//! ## 符号
//! 总有功/无功设定与实测使用独立的符号约定 `positive_is_discharge`（`true` 正放负充，
//! `false` 正充负放），必须与北向一致，这是 [`crate::emu`] 的 EMU 口径之外的例外。
//! 成员自己的 `p_set`、`p_actual` 点位可以用 `p_set_positive_is_discharge`、
//! `p_actual_positive_is_discharge` 单独覆盖，缺省沿用协调控制的约定；`q_set`、`q_actual`
//! 没有单独覆盖，总是按协调控制的约定读写。
//!
//! ## 可用性与 SOC
//! 成员通信中断、报故障，立即判为不可用，份额转给其余成员；恢复可用需连续 `recover_ticks`
//! 个周期检测正常，防止抖动。成员配置了 `soc` 才参与：
//! - **SOC 许可**（EMU 开启 `soc_protect` 时）：到充电限值的成员只禁它自己充电，到放电限值的
//!   只禁放电，不影响其它成员；EMU 的 `permission`（点位 2）汇总为所有可用成员的综合结果；
//! - **SOC 加权**（运行参数 `coordinator.soc_weight`，默认关闭，可由前端修改并落盘）：
//!   放电时 SOC 高的多放，充电时 SOC 低的多充；关闭则按 `rated_kw`（缺省 `rated_kva`）分配。
//!
//! 无功不参与 SOC 许可和加权，总是按 `rated_kva` 分配，并受 `P²+Q²≤S²` 约束
//! （[`crate::power_alloc::q_bounds`]）；约束要用到该成员的有功，所以总是先分配有功、
//! 再用分配结果（未启用 AGC 时用实测值）约束无功，这与合并前的协调控制器一致。

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use collector_core::{
    center::data_center,
    config::program_conf::{CoordinatorMember, CoordinatorProgram, PointAddr},
    core::point::{DataPoint, DownDataPoint, Val},
    dispatch::{NorthboundGate, register_northbound_gate},
    down,
    runtime::{
        core::{get_runtime, try_get_runtime},
        emu::{ControlSource, EmuPermission},
    },
};
use parking_lot::Mutex;
use tokio::time::Instant;

use crate::{
    DataDriven,
    emu::{
        AGC_DEC_BLOCK, AGC_INC_BLOCK, AVAILABLE_MEMBERS, AVC_DEC_BLOCK, AVC_INC_BLOCK, P_LOWER,
        P_UNMET, P_UPPER, Point, Q_LOWER, Q_UNMET, Q_UPPER, TOTAL_P, TOTAL_P_SET, TOTAL_Q,
        TOTAL_Q_SET,
    },
    power_alloc::{Allocation, Bounds, allocate, p_range_from_max, q_bounds},
    strategy::{Schedule, Strategy, StrategyError},
};

/// EMU 口径之外的转换：把一个按 `from` 约定读到的值换算成按 `to` 约定表示。
/// 两个约定相同则原样返回，否则取反
pub fn convert_sign(
    value: f64,
    from_positive_is_discharge: bool,
    to_positive_is_discharge: bool,
) -> f64 {
    if from_positive_is_discharge == to_positive_is_discharge {
        value
    } else {
        -value
    }
}

/// 一台成员此刻的状态，供换算区间和权重
#[derive(Debug, Clone, Copy, Default)]
pub struct MemberState {
    pub rated_kva: f64,
    pub rated_kw: f64,
    /// 已经过防抖的可用性（通信正常、无故障）
    pub available: bool,
    pub p_actual: f64,
    pub q_actual: f64,
    pub soc: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct AllocParams {
    /// 总有功/无功设定的符号约定：`true` 正放负充
    pub positive_is_discharge: bool,
    /// 是否启用 SOC 保护（逐台禁充禁放）
    pub soc_protect: bool,
    /// 是否按 SOC 加权有功
    pub soc_weight: bool,
    pub charge_limit: f64,
    pub discharge_limit: f64,
}

impl AllocParams {
    fn needs_soc(&self) -> bool {
        self.soc_protect || self.soc_weight
    }

    /// `target`（按本约定）是否代表充电方向
    fn is_charging(&self, target: f64) -> bool {
        if self.positive_is_discharge {
            target < 0.0
        } else {
            target > 0.0
        }
    }
}

/// 禁止充电方向：把区间往"不能充"的一侧收口
fn block_charge(lower: f64, upper: f64, positive_is_discharge: bool) -> (f64, f64) {
    if positive_is_discharge {
        (lower.max(0.0), upper)
    } else {
        (lower, upper.min(0.0))
    }
}

/// 禁止放电方向
fn block_discharge(lower: f64, upper: f64, positive_is_discharge: bool) -> (f64, f64) {
    if positive_is_discharge {
        (lower, upper.min(0.0))
    } else {
        (lower.max(0.0), upper)
    }
}

/// 把一台成员的原始区间（设备上送的最大可充可放，或固定满额）换算成分配用的有功区间和权重。
/// `None` 表示不参与本次分配。权重为 0 的成员直接返回 `None`，而不是把 0 交给
/// [`Bounds::new`]（它会把非正权重回退成 1）。
pub fn member_p_bounds(
    m: &MemberState,
    raw_lower: f64,
    raw_upper: f64,
    target: f64,
    p: &AllocParams,
) -> Option<Bounds> {
    if !m.available {
        return None;
    }
    let soc = if p.needs_soc() {
        Some(m.soc.filter(|s| s.is_finite())?)
    } else {
        None
    };

    let (mut lower, mut upper) = (raw_lower.max(-m.rated_kva), raw_upper.min(m.rated_kva));
    if p.soc_protect
        && let Some(s) = soc
    {
        if s >= p.charge_limit {
            (lower, upper) = block_charge(lower, upper, p.positive_is_discharge);
        }
        if s <= p.discharge_limit {
            (lower, upper) = block_discharge(lower, upper, p.positive_is_discharge);
        }
    }

    let weight = match (p.soc_weight, soc) {
        (true, Some(s)) => {
            if p.is_charging(target) {
                m.rated_kw * (p.charge_limit - s)
            } else {
                m.rated_kw * (s - p.discharge_limit)
            }
        }
        _ => m.rated_kw,
    };
    // `!(w > 0.0)` 同时挡住 0、负数和 NaN
    if !(weight > 0.0) {
        return None;
    }
    Bounds::new(lower, upper, weight)
}

/// 无功区间：不参与 SOC，始终按额定容量加权，并受椭圆约束
pub fn member_q_bounds(
    m: &MemberState,
    raw_lower: f64,
    raw_upper: f64,
    p_ref: f64,
) -> Option<Bounds> {
    if !m.available {
        return None;
    }
    q_bounds(raw_lower, raw_upper, m.rated_kva, p_ref)
}

/// 汇总各可用成员的 SOC，得出系统整体的充放电许可：
/// 所有可用成员都不能充才禁充，都不能放才禁放，一台可用的都没有则禁充禁放。
/// 未启用 SOC 保护时恒为正常。
pub fn aggregate_permission(members: &[MemberState], p: &AllocParams) -> EmuPermission {
    if !p.soc_protect {
        return EmuPermission::Normal;
    }
    let (mut can_charge, mut can_discharge) = (false, false);
    for m in members.iter().filter(|m| m.available) {
        let Some(s) = m.soc.filter(|s| s.is_finite()) else {
            continue;
        };
        can_charge |= s < p.charge_limit;
        can_discharge |= s > p.discharge_limit;
    }
    match (can_charge, can_discharge) {
        (true, true) => EmuPermission::Normal,
        (false, true) => EmuPermission::ChargeDisabled,
        (true, false) => EmuPermission::DischargeDisabled,
        (false, false) => EmuPermission::TotalStop,
    }
}

/// 可用性防抖：变为不可用立即生效，恢复需连续 `need` 个周期正常。
/// 初始为不可用，所以启动后要先稳定 `need` 个周期才会分到功率。
#[derive(Debug, Default)]
pub struct Recovery {
    stable: bool,
    streak: u32,
}

impl Recovery {
    pub fn update(&mut self, ok: bool, need: u32) -> bool {
        if !ok {
            self.stable = false;
            self.streak = 0;
        } else if !self.stable {
            self.streak += 1;
            if self.streak >= need {
                self.stable = true;
            }
        }
        self.stable
    }
}

/// 是否需要重新下发：没发过一定发；目标为 0 时只要上次非 0 就发（保证能真正停下来）；
/// 其余情况变化超过死区才发
pub fn should_send(last: Option<f64>, new: f64, deadband: f64) -> bool {
    match last {
        None => true,
        Some(l) if new == 0.0 => l != 0.0,
        Some(l) => (new - l).abs() > deadband,
    }
}

/// 决定本周期向哪些成员下发、下发多少。
///
/// 通信正常的成员**都按分配结果下发**，包括因故障、SOC 到限、权重为 0 被排除在分配之外的成员
/// （它们分到 0）：否则它们会一直保持上一次的设定，例如充满了还继续充。
/// 通信中断的成员下发不出去，清掉记录，恢复后会重新下发。
/// `last` 只在这里被清空；下发成功后由调用方写入。
pub fn plan_sends(
    alloc: Option<&Allocation>,
    comm_ok: &[bool],
    last: &mut [Option<f64>],
    deadband: f64,
) -> Vec<(usize, f64)> {
    let mut sends = Vec::new();
    for i in 0..comm_ok.len() {
        if !comm_ok[i] {
            last[i] = None;
            continue;
        }
        if let Some(a) = alloc
            && should_send(last[i], a.values[i], deadband)
        {
            sends.push((i, a.values[i]));
        }
    }
    sends
}

const UNMET_WARN_INTERVAL: Duration = Duration::from_secs(30);

/// 持续缺额定期提醒，恢复后重新出现立即告警。有功、无功各自计时。
#[derive(Default)]
struct UnmetWarning {
    last: Option<Instant>,
}

impl UnmetWarning {
    fn should_warn(&mut self, unmet: f64, deadband: f64, now: Instant) -> bool {
        if !(unmet.abs() > deadband) {
            self.last = None;
            return false;
        }
        if self
            .last
            .is_none_or(|last| now.duration_since(last) >= UNMET_WARN_INTERVAL)
        {
            self.last = Some(now);
            return true;
        }
        false
    }
}

struct Inner {
    p_target: Option<f64>,
    q_target: Option<f64>,
    recovery: Vec<Recovery>,
    last_avail: Vec<bool>,
    last_sent_p: Vec<Option<f64>>,
    last_sent_q: Vec<Option<f64>>,
    p_unmet_warning: UnmetWarning,
    q_unmet_warning: UnmetWarning,
    lost_since: Option<Instant>,
    timed_out: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CoordinatorError {
    #[error("program.emu.strategies.coordinator 已开启，但 program.emu.coordinator.members 为空")]
    NoMembers,
    #[error("成员 {0} 的 rated_kva 须大于 0")]
    BadRated(String),
    #[error(
        "必须明确配置 program.emu.coordinator.positive_is_discharge(true=正放负充, false=正充负放)，且要与北向一致"
    )]
    SignUnset,
    #[error("成员 {0} 的 q_upper 与 q_lower 必须同时配置或同时不配置")]
    BadQPair(String),
    #[error("成员 {0} 的 p_max_charge 与 p_max_discharge 必须同时配置或同时不配置")]
    BadPPair(String),
    #[error("成员设备重复: {0}")]
    DupMember(String),
}

pub struct Coordinator {
    members: Vec<CoordinatorMember>,
    positive_is_discharge: bool,
    p_deadband: f64,
    q_deadband: f64,
    upstream_timeout: Option<Duration>,
    recover_ticks: u32,
    tick: Duration,
    inner: Mutex<Inner>,
}

impl Coordinator {
    pub fn new(cfg: &CoordinatorProgram) -> Result<Self, CoordinatorError> {
        if cfg.members.is_empty() {
            return Err(CoordinatorError::NoMembers);
        }
        if let Some(m) = cfg
            .members
            .iter()
            .find(|m| !(m.rated_kva.is_finite() && m.rated_kva > 0.0))
        {
            return Err(CoordinatorError::BadRated(m.dev.clone()));
        }
        let Some(positive_is_discharge) = cfg.positive_is_discharge else {
            return Err(CoordinatorError::SignUnset);
        };
        if let Some(m) = cfg
            .members
            .iter()
            .find(|m| m.q_upper.is_some() != m.q_lower.is_some())
        {
            return Err(CoordinatorError::BadQPair(m.dev.clone()));
        }
        if let Some(m) = cfg
            .members
            .iter()
            .find(|m| m.p_max_charge.is_some() != m.p_max_discharge.is_some())
        {
            return Err(CoordinatorError::BadPPair(m.dev.clone()));
        }
        for (i, m) in cfg.members.iter().enumerate() {
            if cfg.members[..i].iter().any(|o| o.dev == m.dev) {
                return Err(CoordinatorError::DupMember(m.dev.clone()));
            }
        }
        let n = cfg.members.len();
        // 门禁只看 EMU 的控制源（全局、静态方法），不持有任何协调控制自己的状态
        register_northbound_gate(Arc::new(Gate));
        Ok(Self {
            members: cfg.members.clone(),
            positive_is_discharge,
            p_deadband: cfg.p_deadband,
            q_deadband: cfg.q_deadband,
            upstream_timeout: (cfg.upstream_timeout_ms > 0)
                .then(|| Duration::from_millis(cfg.upstream_timeout_ms)),
            recover_ticks: cfg.recover_ticks.max(1),
            tick: Duration::from_millis(cfg.tick_ms.max(1)),
            inner: Mutex::new(Inner {
                p_target: None,
                q_target: None,
                recovery: (0..n).map(|_| Recovery::default()).collect(),
                last_avail: vec![false; n],
                last_sent_p: vec![None; n],
                last_sent_q: vec![None; n],
                p_unmet_warning: UnmetWarning::default(),
                q_unmet_warning: UnmetWarning::default(),
                lost_since: None,
                timed_out: false,
            }),
        })
    }

    async fn params() -> Result<AllocParams, StrategyError> {
        let runtime = get_runtime().await?;
        Ok(AllocParams {
            positive_is_discharge: false, // 由调用处按本实例覆盖
            soc_protect: collector_core::config::config_provider::config_provider()
                .program()
                .emu
                .strategies
                .soc_protect,
            soc_weight: runtime.emu_runtime.coordinator.soc_weight(),
            charge_limit: runtime.emu_runtime.soc_protect.charge_limit(),
            discharge_limit: runtime.emu_runtime.soc_protect.discharge_limit(),
        })
    }

    fn remote() -> bool {
        try_get_runtime()
            .and_then(|r| r.emu_runtime.control_source().ok())
            .is_some_and(|c| matches!(c, ControlSource::Remote))
    }

    /// 读一次现场状态、重新分配，并把需要变化的成员下发出去。
    async fn run(&self, new_p: Option<f64>, new_q: Option<f64>) -> Result<(), StrategyError> {
        let mut params = Self::params().await?;
        params.positive_is_discharge = self.positive_is_discharge;
        let center = data_center();
        let read = |dev: &str, id: u32| center.read(dev, id);
        let remote = Self::remote();

        let (
            total_p,
            total_q,
            p_sends,
            q_sends,
            states,
            p_alloc,
            q_alloc,
            p_upper_sum,
            p_lower_sum,
            q_upper_sum,
            q_lower_sum,
        ) = {
            let mut inner = self.inner.lock();

            // 上级失联清零：仅在远方时才判断，就地时本地来源负责目标
            let masters = collector_core::dock::iec104::connected_masters();
            match (self.upstream_timeout, remote, masters) {
                (Some(timeout), true, Some(0)) => {
                    let since = *inner.lost_since.get_or_insert_with(Instant::now);
                    if !inner.timed_out && since.elapsed() >= timeout {
                        inner.timed_out = true;
                        inner.p_target = Some(0.0);
                        inner.q_target = Some(0.0);
                        tracing::warn!("[协调控制] 上级失联超过 {:?}, 总设定值已清零", timeout);
                    }
                }
                _ => {
                    inner.lost_since = None;
                    inner.timed_out = false;
                }
            }

            if let Some(v) = new_p {
                inner.p_target = Some(v);
            }
            if let Some(v) = new_q {
                inner.q_target = Some(v);
            }

            let mut states = Vec::with_capacity(self.members.len());
            let mut comm_ok = Vec::with_capacity(self.members.len());
            let mut raw_p = Vec::with_capacity(self.members.len());
            let mut raw_q = Vec::with_capacity(self.members.len());
            for (i, m) in self.members.iter().enumerate() {
                let comm = read(&m.dev, m.comm_point)
                    .and_then(|p| p.value.as_u32().ok())
                    .is_some_and(|v| v == 0);
                let healthy = fault_ok(&read, &m.fault);
                let soc = m
                    .soc
                    .as_ref()
                    .and_then(|addr| read(&addr.dev, addr.point))
                    .and_then(|p| p.value.as_f64().ok());

                let p_actual_sign = m
                    .p_actual_positive_is_discharge
                    .unwrap_or(self.positive_is_discharge);
                let p_actual = read(&m.dev, m.p_actual)
                    .and_then(|p| p.value.as_f64().ok())
                    .map(|v| convert_sign(v, p_actual_sign, self.positive_is_discharge))
                    .unwrap_or(0.0);
                let q_actual = read(&m.dev, m.q_actual)
                    .and_then(|p| p.value.as_f64().ok())
                    .unwrap_or(0.0);

                let cap = m.rated_kw.unwrap_or(m.rated_kva);
                let p_range = match (m.p_max_charge, m.p_max_discharge) {
                    (Some(pc), Some(pd)) => read(&m.dev, pc)
                        .and_then(|p| p.value.as_f64().ok())
                        .zip(read(&m.dev, pd).and_then(|p| p.value.as_f64().ok()))
                        .and_then(|(c, d)| p_range_from_max(c, d, self.positive_is_discharge)),
                    _ => p_range_from_max(cap, cap, self.positive_is_discharge),
                };
                let q_range = match (m.q_lower, m.q_upper) {
                    (Some(lo), Some(hi)) => read(&m.dev, lo)
                        .and_then(|p| p.value.as_f64().ok())
                        .zip(read(&m.dev, hi).and_then(|p| p.value.as_f64().ok())),
                    _ => Some((-m.rated_kva, m.rated_kva)),
                };

                let available = inner.recovery[i].update(
                    comm && healthy && p_range.is_some() && q_range.is_some(),
                    self.recover_ticks,
                );
                if available != inner.last_avail[i] {
                    inner.last_avail[i] = available;
                    if available {
                        tracing::info!("[协调控制] {} 恢复可用, 参与功率分配", m.dev);
                    } else {
                        tracing::warn!(
                            "[协调控制] {} 不可用(通信{}, 故障{}, 限值{}), 功率重新分配",
                            m.dev,
                            if comm { "正常" } else { "中断" },
                            if healthy { "无" } else { "有或读不到" },
                            if p_range.is_some() && q_range.is_some() {
                                "正常"
                            } else {
                                "异常或未上送"
                            },
                        );
                    }
                }
                comm_ok.push(comm);
                let (p_lower, p_upper) = p_range.unwrap_or((0.0, 0.0));
                let (q_lower, q_upper) = q_range.unwrap_or((0.0, 0.0));
                raw_p.push((p_lower, p_upper));
                raw_q.push((q_lower, q_upper));
                states.push(MemberState {
                    rated_kva: m.rated_kva,
                    rated_kw: cap,
                    available,
                    p_actual,
                    q_actual,
                    soc,
                });
            }

            let p_target = inner.p_target;
            let p_bounds: Vec<Option<Bounds>> = (0..states.len())
                .map(|i| {
                    p_target.and_then(|t| {
                        member_p_bounds(&states[i], raw_p[i].0, raw_p[i].1, t, &params)
                    })
                })
                .collect();
            let p_alloc = p_target.map(|t| allocate(t, &p_bounds));
            let p_ref = |i: usize| p_alloc.as_ref().map_or(states[i].p_actual, |a| a.values[i]);

            let q_target = inner.q_target;
            let q_bounds_v: Vec<Option<Bounds>> = (0..states.len())
                .map(|i| {
                    q_target
                        .and_then(|_| member_q_bounds(&states[i], raw_q[i].0, raw_q[i].1, p_ref(i)))
                })
                .collect();
            let q_alloc = q_target.map(|t| allocate(t, &q_bounds_v));

            let p_sends = plan_sends(
                p_alloc.as_ref(),
                &comm_ok,
                &mut inner.last_sent_p,
                self.p_deadband,
            );
            let q_sends = plan_sends(
                q_alloc.as_ref(),
                &comm_ok,
                &mut inner.last_sent_q,
                self.q_deadband,
            );

            let sum_upper = |b: &[Option<Bounds>]| b.iter().flatten().map(|x| x.upper).sum::<f64>();
            let sum_lower = |b: &[Option<Bounds>]| b.iter().flatten().map(|x| x.lower).sum::<f64>();
            // 实测之和按“通信正常”统计：故障成员只要还能通信，它的实测就是真实出力，
            // 防逆流/需量保护估算关口功率时不能漏掉
            let comm_sum = |f: fn(&MemberState) -> f64| {
                (0..states.len())
                    .filter(|&i| comm_ok[i])
                    .map(|i| f(&states[i]))
                    .sum::<f64>()
            };
            (
                comm_sum(|s| s.p_actual),
                comm_sum(|s| s.q_actual),
                p_sends,
                q_sends,
                states,
                p_alloc,
                q_alloc,
                sum_upper(&p_bounds),
                sum_lower(&p_bounds),
                sum_upper(&q_bounds_v),
                sum_lower(&q_bounds_v),
            )
        };

        // 汇总许可、对外点位
        let runtime = get_runtime().await?;
        runtime
            .emu_runtime
            .set_permission(aggregate_permission(&states, &params));
        let available = states.iter().filter(|s| s.available).count();
        let p_unmet = p_alloc.as_ref().map_or(0.0, |a| a.unmet);
        let q_unmet = q_alloc.as_ref().map_or(0.0, |a| a.unmet);
        let eps = 1e-6;
        let p_target = { self.inner.lock().p_target };
        let q_target = { self.inner.lock().q_target };
        let active_p = p_target.is_some();
        let active_q = q_target.is_some();

        // 设定点在首次下发前数据中心里没有，页面无法展示和修改；缺失时以 0 初始化
        if center.read("emu", TOTAL_P_SET.id).is_none() {
            center.ingest(
                "emu",
                vec![point(&TOTAL_P_SET, "总有功设定", Val::F64(0.0), Some("kW"))],
            );
        }
        if center.read("emu", TOTAL_Q_SET.id).is_none() {
            center.ingest(
                "emu",
                vec![point(
                    &TOTAL_Q_SET,
                    "总无功设定",
                    Val::F64(0.0),
                    Some("kvar"),
                )],
            );
        }

        center.ingest(
            "emu",
            vec![
                point(&TOTAL_P, "总有功功率", Val::F64(total_p), Some("kW")),
                point(&TOTAL_Q, "总无功功率", Val::F64(total_q), Some("kvar")),
                point(&P_UPPER, "有功可调上限", Val::F64(p_upper_sum), Some("kW")),
                point(&P_LOWER, "有功可调下限", Val::F64(p_lower_sum), Some("kW")),
                point(
                    &Q_UPPER,
                    "无功可调上限",
                    Val::F64(q_upper_sum),
                    Some("kvar"),
                ),
                point(
                    &Q_LOWER,
                    "无功可调下限",
                    Val::F64(q_lower_sum),
                    Some("kvar"),
                ),
                point(
                    &AGC_INC_BLOCK,
                    "AGC增闭锁",
                    Val::U8(u8::from(
                        active_p && p_target.unwrap_or(0.0) >= p_upper_sum - eps,
                    )),
                    None,
                ),
                point(
                    &AGC_DEC_BLOCK,
                    "AGC减闭锁",
                    Val::U8(u8::from(
                        active_p && p_target.unwrap_or(0.0) <= p_lower_sum + eps,
                    )),
                    None,
                ),
                point(
                    &AVC_INC_BLOCK,
                    "AVC增闭锁",
                    Val::U8(u8::from(
                        active_q && q_target.unwrap_or(0.0) >= q_upper_sum - eps,
                    )),
                    None,
                ),
                point(
                    &AVC_DEC_BLOCK,
                    "AVC减闭锁",
                    Val::U8(u8::from(
                        active_q && q_target.unwrap_or(0.0) <= q_lower_sum + eps,
                    )),
                    None,
                ),
                point(&P_UNMET, "AGC未满足有功", Val::F64(p_unmet), Some("kW")),
                point(&Q_UNMET, "AVC未满足无功", Val::F64(q_unmet), Some("kvar")),
                point(
                    &AVAILABLE_MEMBERS,
                    "可用成员数",
                    Val::U8(available as u8),
                    None,
                ),
            ],
        );
        let (warn_p, warn_q) = {
            let mut inner = self.inner.lock();
            let now = Instant::now();
            (
                inner
                    .p_unmet_warning
                    .should_warn(p_unmet, self.p_deadband, now),
                inner
                    .q_unmet_warning
                    .should_warn(q_unmet, self.q_deadband, now),
            )
        };
        if warn_p {
            tracing::warn!("[协调控制] 总有功有 {p_unmet:.1}kW 无法满足(可用 {available} 台)");
        }
        if warn_q {
            tracing::warn!("[协调控制] 总无功有 {q_unmet:.1}kvar 无法满足(可用 {available} 台)");
        }

        for (i, v) in p_sends {
            let m = &self.members[i];
            let sign = m
                .p_set_positive_is_discharge
                .unwrap_or(self.positive_is_discharge);
            let raw = convert_sign(v, self.positive_is_discharge, sign);
            match center
                .dispatch(&m.dev, vec![down!(id: m.p_set, Val::F64(raw))])
                .await
            {
                Ok(()) => {
                    self.inner.lock().last_sent_p[i] = Some(v);
                    tracing::info!("[协调控制] {} 下发有功 {v:.1}kW", m.dev);
                }
                Err(e) => tracing::warn!("[协调控制] {} 下发有功失败: {e}", m.dev),
            }
        }
        for (i, v) in q_sends {
            let m = &self.members[i];
            match center
                .dispatch(&m.dev, vec![down!(id: m.q_set, Val::F64(v))])
                .await
            {
                Ok(()) => {
                    self.inner.lock().last_sent_q[i] = Some(v);
                    tracing::info!("[协调控制] {} 下发无功 {v:.1}kvar", m.dev);
                }
                Err(e) => tracing::warn!("[协调控制] {} 下发无功失败: {e}", m.dev),
            }
        }
        Ok(())
    }
}

fn fault_ok(read: &dyn Fn(&str, u32) -> Option<DataPoint>, fault: &Option<PointAddr>) -> bool {
    match fault {
        None => true,
        Some(addr) => read(&addr.dev, addr.point)
            .and_then(|p| p.value.as_u32().ok())
            .is_some_and(|v| v == 0),
    }
}

fn point(p: &Point, name: &'static str, value: Val, unit: Option<&'static str>) -> DataPoint {
    DataPoint {
        id: p.id,
        key: p.key.into(),
        name: name.into(),
        value,
        translator: None,
        bits: None,
        words: None,
        unit: unit.map(Into::into),
        level: None,
    }
}

/// 北向下发门禁：总有功/无功设定只在"远方"（EMU 控制源 = Remote）时接受北向写入，
/// 本地 API、脚本、计划曲线不受影响。EMU 未启用或尚未启动完成时一律拒绝北向写入
/// （此时根本没有协调控制在运行，不应该让北向直接改到成员的目标）。
/// 只读取全局的 EMU 控制源，不持有协调控制自己的状态，因此可以是无状态的单例。
struct Gate;

impl NorthboundGate for Gate {
    fn allow(&self, dev_id: &str, point: &DownDataPoint) -> bool {
        if dev_id != "emu" {
            return true;
        }
        if !(TOTAL_P_SET.matches(&point.point) || TOTAL_Q_SET.matches(&point.point)) {
            return true;
        }
        Coordinator::remote()
    }
}

#[async_trait]
impl Strategy for Coordinator {
    fn name(&self) -> &str {
        "协调控制"
    }

    fn schedule(&self) -> Schedule {
        Schedule::Interval(self.tick)
    }

    async fn on_tick(&mut self) -> Result<(), StrategyError> {
        self.run(None, None).await
    }
}

#[async_trait]
impl DataDriven for Coordinator {
    async fn down(&self, points: &[DownDataPoint]) -> Result<(), StrategyError> {
        let mut p = None;
        let mut q = None;
        for dp in points {
            if TOTAL_P_SET.matches(&dp.point) {
                if let Ok(v) = dp.value.as_f64() {
                    p = Some(v);
                }
            } else if TOTAL_Q_SET.matches(&dp.point)
                && let Ok(v) = dp.value.as_f64()
            {
                q = Some(v);
            }
        }
        if p.is_some() || q.is_some() {
            if let Some(v) = p {
                data_center().ingest(
                    "emu",
                    vec![point(&TOTAL_P_SET, "总有功设定", Val::F64(v), Some("kW"))],
                );
            }
            if let Some(v) = q {
                data_center().ingest(
                    "emu",
                    vec![point(&TOTAL_Q_SET, "总无功设定", Val::F64(v), Some("kvar"))],
                );
            }
            self.run(p, q).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmet_warning_throttles_until_recovery() {
        let mut warning = UnmetWarning::default();
        let now = Instant::now();
        assert!(!warning.should_warn(0.0, 1.0, now));
        assert!(warning.should_warn(-50.0, 1.0, now));
        // 每 500ms 重算且缺额变化也不会刷屏。
        for tick in 1..60 {
            assert!(!warning.should_warn(
                -50.0 - tick as f64,
                1.0,
                now + Duration::from_millis(tick * 500)
            ));
        }
        assert!(warning.should_warn(-50.0, 1.0, now + UNMET_WARN_INTERVAL));
        assert!(!warning.should_warn(-50.0, 1.0, now + UNMET_WARN_INTERVAL));
        // 回到死区内重置，新的缺额立即告警。
        assert!(!warning.should_warn(1.0, 1.0, now + UNMET_WARN_INTERVAL));
        assert!(warning.should_warn(50.0, 1.0, now + UNMET_WARN_INTERVAL));
    }

    fn params(positive_is_discharge: bool, protect: bool, weight: bool) -> AllocParams {
        AllocParams {
            positive_is_discharge,
            soc_protect: protect,
            soc_weight: weight,
            charge_limit: 95.0,
            discharge_limit: 5.0,
        }
    }

    fn m(rated: f64, available: bool, soc: Option<f64>) -> MemberState {
        MemberState {
            rated_kva: rated,
            rated_kw: rated,
            available,
            p_actual: 0.0,
            q_actual: 0.0,
            soc,
        }
    }

    fn approx(a: f64, e: f64) {
        assert!((a - e).abs() < 1e-6, "{a} != {e}");
    }

    fn plan_p(target: f64, members: &[MemberState], p: &AllocParams) -> Allocation {
        let bounds: Vec<Option<Bounds>> = members
            .iter()
            .map(|mm| member_p_bounds(mm, -mm.rated_kva, mm.rated_kva, target, p))
            .collect();
        allocate(target, &bounds)
    }

    #[test]
    fn sign_conversion() {
        assert_eq!(convert_sign(50.0, false, false), 50.0);
        assert_eq!(convert_sign(50.0, false, true), -50.0);
        assert_eq!(convert_sign(50.0, true, true), 50.0);
        assert_eq!(convert_sign(0.0, false, true), 0.0);
    }

    #[test]
    fn without_soc_weight_splits_by_rated_positive_charge() {
        let ms = [m(500.0, true, Some(20.0)), m(500.0, true, Some(80.0))];
        let r = plan_p(200.0, &ms, &params(false, true, false));
        approx(r.values[0], 100.0);
        approx(r.values[1], 100.0);
    }

    #[test]
    fn soc_weight_respects_sign_convention() {
        // positive_is_discharge=true：目标为正表示放电，SOC 高的应多放
        let ms = [m(500.0, true, Some(20.0)), m(500.0, true, Some(80.0))];
        let r = plan_p(200.0, &ms, &params(true, true, true));
        // 权重 (20-5):(80-5) = 1:5
        approx(r.values[0], 200.0 / 6.0);
        approx(r.values[1], 200.0 * 5.0 / 6.0);

        // positive_is_discharge=false：目标为正表示充电，SOC 低的应多充
        let r = plan_p(200.0, &ms, &params(false, true, true));
        // 权重 (95-20):(95-80) = 75:15 = 5:1
        approx(r.values[0], 200.0 * 5.0 / 6.0);
        approx(r.values[1], 200.0 / 6.0);
    }

    #[test]
    fn unavailable_member_share_moves_to_others() {
        let ms = [m(500.0, false, Some(50.0)), m(500.0, true, Some(50.0))];
        let r = plan_p(200.0, &ms, &params(false, true, false));
        approx(r.values[0], 0.0);
        approx(r.values[1], 200.0);
        approx(r.unmet, 0.0);
    }

    #[test]
    fn member_at_soc_limit_does_not_block_others() {
        let ms = [m(500.0, true, Some(96.0)), m(500.0, true, Some(50.0))];
        // 充电：第一台满了只禁它自己充
        let r = plan_p(200.0, &ms, &params(false, true, false));
        approx(r.values[0], 0.0);
        approx(r.values[1], 200.0);
        // 放电不受影响，两台平分
        let r = plan_p(-200.0, &ms, &params(false, true, false));
        approx(r.values[0], -100.0);
        approx(r.values[1], -100.0);
    }

    #[test]
    fn member_without_soc_is_exempt_from_protect_and_weight() {
        let ms = [m(500.0, true, None), m(500.0, true, Some(50.0))];
        // 不需要 SOC 时两台都参与
        let r = plan_p(200.0, &ms, &params(false, false, false));
        approx(r.values[0], 100.0);
        approx(r.values[1], 100.0);
        // 开启保护或加权时，没有 soc 的成员直接不参与（需要 SOC 却读不到）
        let r = plan_p(200.0, &ms, &params(false, true, false));
        approx(r.values[0], 0.0);
        approx(r.values[1], 200.0);
    }

    #[test]
    fn all_unavailable_whole_target_is_unmet() {
        let ms = [m(500.0, false, Some(50.0)), m(500.0, false, Some(50.0))];
        let r = plan_p(200.0, &ms, &params(false, true, true));
        approx(r.values[0], 0.0);
        approx(r.values[1], 0.0);
        assert_eq!(r.unmet, 200.0);
    }

    #[test]
    fn zero_weight_member_is_excluded_not_reset_to_one() {
        let ms = [m(500.0, true, Some(5.0)), m(500.0, true, Some(50.0))];
        // 正充负放下 -100 为放电：权重 (5-5)=0 的成员不参与
        let r = plan_p(-100.0, &ms, &params(false, false, true));
        approx(r.values[0], 0.0);
        approx(r.values[1], -100.0);
    }

    #[test]
    fn permission_aggregates_over_available_members() {
        let p = params(false, true, false);
        assert_eq!(
            aggregate_permission(&[m(1.0, true, Some(96.0)), m(1.0, true, Some(50.0))], &p),
            EmuPermission::Normal
        );
        assert_eq!(
            aggregate_permission(&[m(1.0, true, Some(96.0)), m(1.0, true, Some(97.0))], &p),
            EmuPermission::ChargeDisabled
        );
        assert_eq!(
            aggregate_permission(&[m(1.0, true, Some(4.0)), m(1.0, true, Some(3.0))], &p),
            EmuPermission::DischargeDisabled
        );
        assert_eq!(
            aggregate_permission(&[m(1.0, false, Some(50.0)), m(1.0, true, Some(96.0))], &p),
            EmuPermission::ChargeDisabled
        );
        assert_eq!(
            aggregate_permission(&[m(1.0, false, Some(50.0))], &p),
            EmuPermission::TotalStop
        );
        assert_eq!(
            aggregate_permission(&[m(1.0, false, None)], &params(false, false, false)),
            EmuPermission::Normal
        );
    }

    #[test]
    fn recovery_needs_consecutive_ok_ticks() {
        let mut r = Recovery::default();
        assert!(!r.update(true, 3));
        assert!(!r.update(true, 3));
        assert!(r.update(true, 3));
        assert!(!r.update(false, 3));
        assert!(!r.update(true, 3));
        assert!(!r.update(true, 3));
        assert!(r.update(true, 3));
    }

    #[test]
    fn send_respects_deadband_but_always_stops() {
        assert!(should_send(None, 10.0, 1.0));
        assert!(!should_send(Some(10.0), 10.5, 1.0));
        assert!(should_send(Some(10.0), 12.0, 1.0));
        assert!(should_send(Some(0.4), 0.0, 1.0));
        assert!(!should_send(Some(0.0), 0.0, 1.0));
    }

    #[test]
    fn excluded_member_with_comm_is_told_zero() {
        // 第一台充到上限（权重为 0 被排除），上次还在按 100 充电：必须收到 0，不能保持 100
        let ms = [m(500.0, true, Some(96.0)), m(500.0, true, Some(50.0))];
        let alloc = plan_p(200.0, &ms, &params(false, true, true));
        let mut last = vec![Some(100.0), Some(100.0)];
        let sends = plan_sends(Some(&alloc), &[true, true], &mut last, 1.0);
        assert_eq!(sends.len(), 2);
        assert_eq!(sends[0], (0, 0.0));
        approx(sends[1].1, 200.0);
        // 故障（不可用）但通信正常的同样收到 0
        let ms = [m(500.0, false, Some(50.0)), m(500.0, true, Some(50.0))];
        let alloc = plan_p(200.0, &ms, &params(false, false, false));
        let mut last = vec![Some(100.0), Some(100.0)];
        let sends = plan_sends(Some(&alloc), &[true, true], &mut last, 1.0);
        assert_eq!(sends[0], (0, 0.0));
    }

    #[test]
    fn comm_lost_member_is_skipped_and_resent_later() {
        let ms = [m(500.0, true, None), m(500.0, true, None)];
        let alloc = plan_p(200.0, &ms, &params(false, false, false));
        let mut last = vec![Some(100.0), Some(100.0)];
        // 值没变：都不发；第二台通信中断：记录被清空
        let sends = plan_sends(Some(&alloc), &[true, false], &mut last, 1.0);
        assert!(sends.is_empty());
        assert_eq!(last[1], None);
        // 通信恢复后即使值没变也重新下发
        let sends = plan_sends(Some(&alloc), &[true, true], &mut last, 1.0);
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].0, 1);
        // 没有目标时不下发
        assert!(plan_sends(None, &[true, true], &mut [None, None], 1.0).is_empty());
    }

    #[test]
    fn q_ellipse_still_applies() {
        let mm = m(500.0, true, None);
        // P=400 时 Q 最多 ±300
        let b = member_q_bounds(&mm, -1000.0, 1000.0, 400.0).unwrap();
        approx(b.upper, 300.0);
        approx(b.lower, -300.0);
    }

    fn mk_member(dev: &str, rated: f64) -> CoordinatorMember {
        CoordinatorMember {
            dev: dev.into(),
            rated_kva: rated,
            rated_kw: None,
            p_set: 1,
            q_set: 2,
            p_actual: 3,
            q_actual: 4,
            p_max_charge: None,
            p_max_discharge: None,
            q_upper: None,
            q_lower: None,
            comm_point: 0xFFFF,
            fault: None,
            soc: None,
            p_set_positive_is_discharge: None,
            p_actual_positive_is_discharge: None,
        }
    }

    fn base_cfg(members: Vec<CoordinatorMember>) -> CoordinatorProgram {
        CoordinatorProgram {
            tick_ms: 500,
            upstream_timeout_ms: 60_000,
            p_deadband: 1.0,
            q_deadband: 1.0,
            positive_is_discharge: Some(false),
            recover_ticks: 3,
            members,
        }
    }

    #[test]
    fn new_rejects_bad_config() {
        assert!(matches!(
            Coordinator::new(&base_cfg(vec![])),
            Err(CoordinatorError::NoMembers)
        ));
        assert!(matches!(
            Coordinator::new(&base_cfg(vec![mk_member("a", 0.0)])),
            Err(CoordinatorError::BadRated(_))
        ));
        let mut cfg = base_cfg(vec![mk_member("a", 100.0)]);
        cfg.positive_is_discharge = None;
        assert!(matches!(
            Coordinator::new(&cfg),
            Err(CoordinatorError::SignUnset)
        ));
        assert!(matches!(
            Coordinator::new(&base_cfg(vec![
                mk_member("a", 100.0),
                mk_member("a", 100.0)
            ])),
            Err(CoordinatorError::DupMember(_))
        ));
        let mut bad_q = mk_member("a", 100.0);
        bad_q.q_upper = Some(1);
        assert!(matches!(
            Coordinator::new(&base_cfg(vec![bad_q])),
            Err(CoordinatorError::BadQPair(_))
        ));
        let mut bad_p = mk_member("a", 100.0);
        bad_p.p_max_charge = Some(1);
        assert!(matches!(
            Coordinator::new(&base_cfg(vec![bad_p])),
            Err(CoordinatorError::BadPPair(_))
        ));
        assert!(
            Coordinator::new(&base_cfg(vec![
                mk_member("a", 100.0),
                mk_member("b", 100.0)
            ]))
            .is_ok()
        );
    }
}
