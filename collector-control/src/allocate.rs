//! 协调分配：把站级有功、无功目标拆分到各单元。纯函数，无状态、无 I/O。
//!
//! 输入为每个单元的可用范围与状态，输出为各单元设定值与未分配余量。规则见
//! `docs/emu-points.md` §7.2–§7.5 与架构文档 §6、§16.5。
//!
//! 不变量（测试覆盖）：
//! - Σ分配 + 未分配余量 = 目标；
//! - 每个单元的分配不越出它的可用范围；
//! - 不在候选集合中的单元分配为 0；
//! - 目标为 0 时全部为 0。

/// SOC 均衡控制（4021）的位定义。
pub mod balance_bits {
    /// 均衡算法禁用：按可用容量比例分配，其余位无效。
    pub const DISABLE: u32 = 1 << 0;
    /// 均衡死区使能：单元间 SOC 极差小于 SOC 均衡死区时不做均衡。
    pub const DEADBAND: u32 = 1 << 1;
    /// 涓流控制使能：接近 SOC 上/下限时线性降低充/放电能力。
    pub const TRICKLE: u32 = 1 << 2;
    /// SOH 均衡使能：分配权重乘以 SOH，衰减大的单元少承担。
    pub const SOH: u32 = 1 << 3;
    /// 效率优化使能：总功率较低时集中给部分单元。
    pub const EFFICIENCY: u32 = 1 << 4;
}

/// 单个单元的分配输入。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitInput {
    /// 是否参与分配（在线、可控、未锁存故障、非停机）。
    pub eligible: bool,
    /// 可放电上限（≥ 0，kW），已叠加额定、能力、SOC 保护。
    pub dis: f64,
    /// 可充电上限（≥ 0，kW）。
    pub chg: f64,
    pub soc: Option<f64>,
    pub soh: Option<f64>,
    pub rated: f64,
}

/// 均衡与效率参数，来自 4021、4025–4027 与 SOC 上下限。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BalanceParams {
    pub bits: u32,
    /// SOC 均衡死区（%）。
    pub soc_deadband: f64,
    /// 充电涓流阈值（SOC %）。
    pub trickle_chg_soc: f64,
    /// 放电涓流阈值（SOC %）。
    pub trickle_dis_soc: f64,
    pub soc_min: f64,
    pub soc_max: f64,
}

impl BalanceParams {
    fn has(&self, bit: u32) -> bool {
        self.bits & balance_bits::DISABLE == 0 && self.bits & bit != 0
    }
}

/// 效率优化：投入单元的负载率上限。挑选能以不超过该负载率承担目标的最少单元，
/// 既让投入的单元处于较高负载（效率较高），又留出余量应对波动。
pub const EFFICIENT_MAX_LOAD: f64 = 0.8;

/// 分配结果。
#[derive(Debug, Clone, PartialEq)]
pub struct Allocation {
    pub alloc: Vec<f64>,
    pub unallocated: f64,
}

/// 涓流：SOC 越过阈值后，把能力从 100% 线性降到 SOC 上/下限处的 0。
///
/// 放电：SOC ≤ 放电涓流阈值时，按 `(SOC − 下限) / (阈值 − 下限)` 缩小可放电功率。
/// 充电：SOC ≥ 充电涓流阈值时，按 `(上限 − SOC) / (上限 − 阈值)` 缩小可充电功率。
pub fn apply_trickle(units: &mut [UnitInput], p: &BalanceParams) {
    if !p.has(balance_bits::TRICKLE) {
        return;
    }
    for u in units.iter_mut() {
        let Some(soc) = u.soc else { continue };
        if soc < p.trickle_dis_soc && p.trickle_dis_soc > p.soc_min {
            let k = ((soc - p.soc_min) / (p.trickle_dis_soc - p.soc_min)).clamp(0.0, 1.0);
            u.dis *= k;
        }
        if soc > p.trickle_chg_soc && p.soc_max > p.trickle_chg_soc {
            let k = ((p.soc_max - soc) / (p.soc_max - p.trickle_chg_soc)).clamp(0.0, 1.0);
            u.chg *= k;
        }
    }
}

/// 有功分配。
///
/// 1. 权重：均衡禁用或处于均衡死区时，权重 = 可用容量（等比例负载率）；否则放电时
///    权重 = 可用容量 × SOC 偏离程度（SOC 高的多放），充电时相反。SOH 均衡再乘以 SOH。
/// 2. 按权重分配，超出单元上限的部分截到上限，剩余量在未饱和单元间再按权重分（注水法），
///    直到分完或全部饱和。剩余量记为未分配余量。
/// 3. 效率优化：先挑出能以 [`EFFICIENT_MAX_LOAD`] 负载率承担目标的最少单元，
///    其余单元分配为 0。
pub fn allocate_p(target: f64, units: &[UnitInput], p: &BalanceParams) -> Allocation {
    let n = units.len();
    let mut alloc = vec![0.0; n];
    if target == 0.0 {
        return Allocation {
            alloc,
            unallocated: 0.0,
        };
    }
    let discharging = target > 0.0;
    let cap = |u: &UnitInput| if discharging { u.dis } else { u.chg }.max(0.0);
    let mut ids: Vec<usize> = (0..n)
        .filter(|&i| units[i].eligible && cap(&units[i]) > 0.0)
        .collect();
    if ids.is_empty() {
        return Allocation {
            alloc,
            unallocated: target,
        };
    }

    if p.has(balance_bits::EFFICIENCY) {
        ids = efficient_subset(target.abs(), &ids, units, discharging);
    }

    let balance = p.bits & balance_bits::DISABLE == 0 && !in_deadband(&ids, units, p);
    let soh = p.has(balance_bits::SOH);
    // 放电偏向高 SOC、充电偏向低 SOC。+1 保证 SOC 在边界时仍有非零权重。
    let room = |soc: f64| {
        let r = if discharging {
            soc - p.soc_min
        } else {
            p.soc_max - soc
        };
        r.max(0.0) + 1.0
    };
    // 没有 SOC 的单元（如声明无电池数据）按有 SOC 单元的平均系数，即相对平均水平按容量分配，
    // 不因缺少 SOC 被压低或抬高。
    let known: Vec<f64> = ids.iter().filter_map(|&i| units[i].soc).map(room).collect();
    let neutral = if known.is_empty() {
        1.0
    } else {
        known.iter().sum::<f64>() / known.len() as f64
    };
    let weight = |i: usize| {
        let u = &units[i];
        let mut w = cap(u);
        if balance {
            w *= u.soc.map_or(neutral, room);
        }
        if soh && let Some(h) = u.soh {
            w *= (h / 100.0).clamp(0.0, 1.0);
        }
        w
    };

    let mut remaining = target.abs();
    let mut open = ids;
    // 每轮至少让一个单元饱和或分完，最多 n 轮。
    for _ in 0..=n {
        if remaining <= 1e-9 || open.is_empty() {
            break;
        }
        let total: f64 = open.iter().map(|&i| weight(i)).sum();
        if total <= 0.0 {
            // 权重全为 0（例如 SOH 都是 0）：退回按容量。
            let total: f64 = open.iter().map(|&i| cap(&units[i]) - alloc[i].abs()).sum();
            if total <= 0.0 {
                break;
            }
            for &i in &open {
                let room = cap(&units[i]) - alloc[i].abs();
                alloc[i] += (remaining * room / total).min(room) * target.signum();
            }
            break;
        }
        let mut next = Vec::with_capacity(open.len());
        let mut placed = 0.0;
        for &i in &open {
            let room = cap(&units[i]) - alloc[i].abs();
            let share = remaining * weight(i) / total;
            if share >= room {
                alloc[i] += room * target.signum();
                placed += room;
            } else {
                alloc[i] += share * target.signum();
                placed += share;
                next.push(i);
            }
        }
        if next.len() == open.len() {
            // 没有单元饱和，本轮已分完。
            break;
        }
        remaining -= placed;
        open = next;
    }
    let placed: f64 = alloc.iter().sum();
    Allocation {
        alloc,
        unallocated: target - placed,
    }
}

/// 均衡死区：候选单元 SOC 极差小于死区时不做均衡。
fn in_deadband(ids: &[usize], units: &[UnitInput], p: &BalanceParams) -> bool {
    if !p.has(balance_bits::DEADBAND) {
        return false;
    }
    let socs: Vec<f64> = ids.iter().filter_map(|&i| units[i].soc).collect();
    if socs.len() < 2 {
        return true;
    }
    let max = socs.iter().cloned().fold(f64::MIN, f64::max);
    let min = socs.iter().cloned().fold(f64::MAX, f64::min);
    max - min < p.soc_deadband
}

/// 效率优化：按均衡优先级排序，依次加入单元，直到可用容量 ≥ 目标 / [`EFFICIENT_MAX_LOAD`]。
/// 全部加入仍不够时返回全部候选。
///
/// 放电优先 SOC 高的，充电优先 SOC 低的；SOC 未知的排在最后；同 SOC 按容量大的优先。
fn efficient_subset(
    target: f64,
    ids: &[usize],
    units: &[UnitInput],
    discharging: bool,
) -> Vec<usize> {
    let cap = |i: usize| {
        if discharging {
            units[i].dis
        } else {
            units[i].chg
        }
    };
    let mut order = ids.to_vec();
    order.sort_by(|&a, &b| {
        let key = |i: usize| {
            units[i]
                .soc
                .map(|s| if discharging { -s } else { s })
                .unwrap_or(f64::MAX)
        };
        key(a).total_cmp(&key(b)).then(cap(b).total_cmp(&cap(a)))
    });
    let need = target / EFFICIENT_MAX_LOAD;
    let mut chosen = Vec::new();
    let mut total = 0.0;
    for i in order {
        chosen.push(i);
        total += cap(i);
        if total >= need {
            break;
        }
    }
    chosen.sort_unstable();
    chosen
}

/// 无功分配。`p_alloc` 为本周期各单元有功分配，`s` 为各单元视在功率上限（0 表示不参与）。
///
/// - 有功优先（1）：无功容量 = √(S² − P²)。
/// - 无功优先（2）：无功容量 = S，再按 √(S² − Q²) 回头收缩有功（由调用方处理）。
/// - 按比例分配（0）：先按有功优先计算；若视在功率超限，P、Q 同比例缩小（由
///   [`scale_proportional`] 处理）。
pub fn allocate_q(target: f64, p_alloc: &[f64], s: &[f64], reactive_first: bool) -> Allocation {
    let n = s.len();
    let mut alloc = vec![0.0; n];
    if target == 0.0 {
        return Allocation {
            alloc,
            unallocated: 0.0,
        };
    }
    let cap: Vec<f64> = (0..n)
        .map(|i| {
            if s[i] <= 0.0 {
                0.0
            } else if reactive_first {
                s[i]
            } else {
                (s[i] * s[i] - p_alloc[i] * p_alloc[i]).max(0.0).sqrt()
            }
        })
        .collect();
    let total: f64 = cap.iter().sum();
    if total <= 0.0 {
        return Allocation {
            alloc,
            unallocated: target,
        };
    }
    let mag = target.abs().min(total);
    for i in 0..n {
        alloc[i] = target.signum() * mag * cap[i] / total;
    }
    Allocation {
        alloc,
        unallocated: target - target.signum() * mag,
    }
}

/// 无功优先时收缩有功：每个单元 |P| ≤ √(S² − Q²)。返回收缩掉的有功总量（计入未分配）。
pub fn shrink_p_for_q(p_alloc: &mut [f64], q_alloc: &[f64], s: &[f64]) -> f64 {
    let mut shed = 0.0;
    for i in 0..p_alloc.len() {
        if s[i] <= 0.0 {
            continue;
        }
        let room = (s[i] * s[i] - q_alloc[i] * q_alloc[i]).max(0.0).sqrt();
        if p_alloc[i].abs() > room {
            let new = room * p_alloc[i].signum();
            shed += p_alloc[i] - new;
            p_alloc[i] = new;
        }
    }
    shed
}

/// 按比例分配：对每个单元，若 √(P² + Q²) > S，P 与 Q 按同一比例缩小到 S。
/// 返回（有功收缩量，无功收缩量）。
pub fn scale_proportional(p_alloc: &mut [f64], q_alloc: &mut [f64], s: &[f64]) -> (f64, f64) {
    let (mut dp, mut dq) = (0.0, 0.0);
    for i in 0..p_alloc.len() {
        if s[i] <= 0.0 {
            continue;
        }
        let mag = p_alloc[i].hypot(q_alloc[i]);
        if mag > s[i] {
            let k = s[i] / mag;
            dp += p_alloc[i] * (1.0 - k);
            dq += q_alloc[i] * (1.0 - k);
            p_alloc[i] *= k;
            q_alloc[i] *= k;
        }
    }
    (dp, dq)
}

/// 站级爬坡：从 `from` 向 `to` 移动，最多 `rate × dt`。`rate ≤ 0` 视为不限速。
pub fn ramp(from: f64, to: f64, rate: f64, dt: f64) -> f64 {
    if rate <= 0.0 || !rate.is_finite() {
        return to;
    }
    let step = rate * dt.max(0.0);
    if (to - from).abs() <= step {
        to
    } else {
        from + step * (to - from).signum()
    }
}
