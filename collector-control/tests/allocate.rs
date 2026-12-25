//! 分配器的性质测试与场景测试。

use collector_control::allocate::{
    Allocation, BalanceParams, EFFICIENT_MAX_LOAD, UnitInput, allocate_p, allocate_q,
    apply_trickle, balance_bits::*, ramp, scale_proportional, shrink_p_for_q,
};

fn unit(dis: f64, chg: f64, soc: f64) -> UnitInput {
    UnitInput {
        eligible: true,
        dis,
        chg,
        soc: Some(soc),
        soh: None,
        rated: 100.0,
    }
}

fn params(bits: u32) -> BalanceParams {
    BalanceParams {
        bits,
        soc_deadband: 5.0,
        trickle_chg_soc: 90.0,
        trickle_dis_soc: 20.0,
        soc_min: 10.0,
        soc_max: 95.0,
    }
}

const EPS: f64 = 1e-6;

/// 所有分配都必须满足的不变量。
fn check_invariants(target: f64, units: &[UnitInput], a: &Allocation) {
    let sum: f64 = a.alloc.iter().sum();
    assert!(
        (sum + a.unallocated - target).abs() < EPS,
        "Σ{sum} + 余量{} ≠ 目标{target}",
        a.unallocated
    );
    for (i, (u, v)) in units.iter().zip(&a.alloc).enumerate() {
        if !u.eligible {
            assert_eq!(*v, 0.0, "不参与的单元 {i} 必须为 0");
        }
        assert!(*v <= u.dis + EPS, "单元 {i} 放电 {v} 超出 {}", u.dis);
        assert!(*v >= -u.chg - EPS, "单元 {i} 充电 {v} 超出 {}", u.chg);
        assert!(v * target >= -EPS, "单元 {i} 方向与目标相反");
    }
    if target == 0.0 {
        assert!(a.alloc.iter().all(|v| *v == 0.0));
    }
    // 只要还有余量，就必须是所有参与单元都已饱和。
    if a.unallocated.abs() > EPS {
        for (u, v) in units.iter().zip(&a.alloc) {
            if u.eligible {
                let cap = if target > 0.0 { u.dis } else { u.chg };
                assert!(
                    (v.abs() - cap).abs() < EPS,
                    "有余量但单元未饱和: {v} / {cap}"
                );
            }
        }
    }
}

/// 简单的确定性伪随机，避免引入依赖。
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

#[test]
fn invariants_hold_for_random_inputs_and_all_bit_combinations() {
    let mut r = Lcg(42);
    for case in 0..4000 {
        let n = 1 + (r.next() * 6.0) as usize;
        let units: Vec<UnitInput> = (0..n)
            .map(|_| UnitInput {
                eligible: r.next() > 0.15,
                dis: if r.next() > 0.1 {
                    r.next() * 120.0
                } else {
                    0.0
                },
                chg: if r.next() > 0.1 {
                    r.next() * 120.0
                } else {
                    0.0
                },
                soc: (r.next() > 0.1).then(|| r.next() * 100.0),
                soh: (r.next() > 0.3).then(|| r.next() * 100.0),
                rated: 50.0 + r.next() * 100.0,
            })
            .collect();
        let target = (r.next() - 0.5) * 800.0;
        let target = if case % 50 == 0 { 0.0 } else { target };
        let bits = case as u32 % 32;
        let mut p = params(bits);
        p.soc_deadband = r.next() * 20.0;
        let mut trickled = units.clone();
        apply_trickle(&mut trickled, &p);
        let a = allocate_p(target, &trickled, &p);
        check_invariants(target, &trickled, &a);
    }
}

#[test]
fn equal_soc_or_disabled_balance_gives_equal_load_ratio() {
    let units = [unit(100.0, 100.0, 50.0), unit(50.0, 50.0, 50.0)];
    for bits in [DISABLE, 0, DEADBAND] {
        let a = allocate_p(90.0, &units, &params(bits));
        assert!(
            (a.alloc[0] - 60.0).abs() < EPS,
            "bits={bits}: {:?}",
            a.alloc
        );
        assert!((a.alloc[1] - 30.0).abs() < EPS);
    }
}

#[test]
fn soc_balance_discharges_high_soc_more_and_charges_low_soc_more() {
    let units = [unit(100.0, 100.0, 80.0), unit(100.0, 100.0, 30.0)];
    let a = allocate_p(100.0, &units, &params(0));
    assert!(a.alloc[0] > a.alloc[1], "放电偏向高 SOC: {:?}", a.alloc);
    let a = allocate_p(-100.0, &units, &params(0));
    assert!(a.alloc[1] < a.alloc[0], "充电偏向低 SOC: {:?}", a.alloc);
    // 禁用后等分
    let a = allocate_p(100.0, &units, &params(DISABLE));
    assert!((a.alloc[0] - a.alloc[1]).abs() < EPS);
}

#[test]
fn deadband_suppresses_balancing_for_small_soc_spread() {
    let units = [unit(100.0, 100.0, 52.0), unit(100.0, 100.0, 50.0)];
    let a = allocate_p(100.0, &units, &params(DEADBAND));
    assert!((a.alloc[0] - a.alloc[1]).abs() < EPS, "极差 2% < 死区 5%");
    let a = allocate_p(100.0, &units, &params(0));
    assert!(a.alloc[0] > a.alloc[1], "未使能死区时仍按 SOC 均衡");
}

#[test]
fn water_filling_redistributes_what_saturated_units_cannot_take() {
    // 高 SOC 单元容量小：均衡权重想多给它，但它只能放 20，剩余转给另一台。
    let units = [unit(20.0, 100.0, 90.0), unit(100.0, 100.0, 20.0)];
    let a = allocate_p(100.0, &units, &params(0));
    assert!((a.alloc[0] - 20.0).abs() < EPS);
    assert!((a.alloc[1] - 80.0).abs() < EPS);
    assert!(a.unallocated.abs() < EPS);
}

#[test]
fn trickle_tapers_capacity_near_soc_limits() {
    let p = params(TRICKLE);
    let mut units = [
        unit(100.0, 100.0, 15.0),
        unit(100.0, 100.0, 92.5),
        unit(100.0, 100.0, 50.0),
    ];
    apply_trickle(&mut units, &p);
    // 放电：(15−10)/(20−10) = 0.5
    assert!((units[0].dis - 50.0).abs() < EPS && units[0].chg == 100.0);
    // 充电：(95−92.5)/(95−90) = 0.5
    assert!((units[1].chg - 50.0).abs() < EPS && units[1].dis == 100.0);
    assert_eq!((units[2].dis, units[2].chg), (100.0, 100.0));
    // 未使能时不变
    let mut u = [unit(100.0, 100.0, 15.0)];
    apply_trickle(&mut u, &params(0));
    assert_eq!(u[0].dis, 100.0);
    // 禁用位优先
    apply_trickle(&mut u, &params(DISABLE | TRICKLE));
    assert_eq!(u[0].dis, 100.0);
}

#[test]
fn soh_balance_gives_degraded_units_less() {
    let mut units = [unit(100.0, 100.0, 50.0), unit(100.0, 100.0, 50.0)];
    units[0].soh = Some(100.0);
    units[1].soh = Some(50.0);
    let a = allocate_p(90.0, &units, &params(SOH));
    assert!((a.alloc[0] - 60.0).abs() < EPS, "{:?}", a.alloc);
    assert!((a.alloc[1] - 30.0).abs() < EPS);
    let a = allocate_p(90.0, &units, &params(0));
    assert!((a.alloc[0] - a.alloc[1]).abs() < EPS, "未使能时不看 SOH");
}

#[test]
fn efficiency_concentrates_low_power_on_few_units() {
    let units = [
        unit(100.0, 100.0, 60.0),
        unit(100.0, 100.0, 80.0),
        unit(100.0, 100.0, 70.0),
        unit(100.0, 100.0, 50.0),
    ];
    let p = params(EFFICIENCY);
    let a = allocate_p(50.0, &units, &p);
    let used: Vec<usize> = (0..4).filter(|&i| a.alloc[i] != 0.0).collect();
    assert_eq!(used, vec![1], "50 kW 只用 SOC 最高的一台: {:?}", a.alloc);
    assert!((a.alloc[1] - 50.0).abs() < EPS);

    // 90 kW：一台能装下，但负载率 90% 超过上限，投入两台
    let a = allocate_p(90.0, &units, &p);
    assert_eq!(
        (0..4).filter(|&i| a.alloc[i] != 0.0).count(),
        2,
        "{:?}",
        a.alloc
    );

    // 120 kW：两台负载率 60% ≤ 80%
    let a = allocate_p(120.0, &units, &p);
    let used: Vec<usize> = (0..4).filter(|&i| a.alloc[i] != 0.0).collect();
    assert_eq!(used.len(), 2, "{:?}", a.alloc);
    assert!(used.contains(&1) && used.contains(&2), "优先 SOC 高的两台");

    // 大功率时全部投入
    let a = allocate_p(350.0, &units, &p);
    assert!(a.alloc.iter().all(|v| *v > 0.0));

    // 充电优先 SOC 低的
    let a = allocate_p(-50.0, &units, &p);
    assert!(a.alloc[3] < 0.0 && a.alloc[1] == 0.0, "{:?}", a.alloc);
    assert_eq!(EFFICIENT_MAX_LOAD, 0.8);
}

#[test]
fn ineligible_and_zero_capacity_units_get_nothing() {
    let mut units = [
        unit(100.0, 100.0, 50.0),
        unit(0.0, 100.0, 5.0),
        unit(100.0, 100.0, 50.0),
    ];
    units[2].eligible = false;
    let a = allocate_p(150.0, &units, &params(0));
    assert_eq!(a.alloc, vec![100.0, 0.0, 0.0]);
    assert!((a.unallocated - 50.0).abs() < EPS);
    let a = allocate_p(30.0, &[], &params(0));
    assert_eq!((a.alloc.len(), a.unallocated), (0, 30.0));
}

#[test]
fn reactive_allocation_respects_priority_and_apparent_power() {
    let s = [100.0, 100.0, 0.0];
    let p = [80.0, 0.0, 50.0];
    // 有功优先：单元 0 无功容量 60，单元 1 为 100，单元 2 不参与。
    let a = allocate_q(80.0, &p, &s, false);
    assert!((a.alloc[0] - 30.0).abs() < EPS && (a.alloc[1] - 50.0).abs() < EPS);
    assert_eq!(a.alloc[2], 0.0);
    let a = allocate_q(200.0, &p, &s, false);
    assert!((a.unallocated - 40.0).abs() < EPS);

    // 无功优先：容量都是 S，再收缩有功。
    let q = allocate_q(160.0, &p, &s, true);
    assert!((q.alloc[0] - 80.0).abs() < EPS);
    let mut pa = p;
    let shed = shrink_p_for_q(&mut pa, &q.alloc, &s);
    assert!((pa[0] - 60.0).abs() < EPS, "√(100²−80²) = 60");
    assert!((shed - 20.0).abs() < EPS);
    assert_eq!(pa[2], 50.0, "不参与无功的单元不收缩");

    // 按比例：P、Q 同比例缩小到 S
    let mut pa = [80.0, 0.0];
    let mut qa = [80.0, 0.0];
    let (dp, dq) = scale_proportional(&mut pa, &mut qa, &[100.0, 100.0]);
    assert!((pa[0].hypot(qa[0]) - 100.0).abs() < EPS);
    assert!((pa[0] - qa[0]).abs() < EPS, "保持 P:Q 比例");
    assert!(dp > 0.0 && dq > 0.0);
}

#[test]
fn ramp_limits_change_per_second() {
    assert_eq!(ramp(0.0, 100.0, 50.0, 1.0), 50.0);
    assert_eq!(ramp(0.0, 100.0, 50.0, 0.2), 10.0);
    assert_eq!(ramp(100.0, -100.0, 50.0, 1.0), 50.0);
    assert_eq!(ramp(90.0, 100.0, 50.0, 1.0), 100.0, "不越过目标");
    assert_eq!(ramp(0.0, 100.0, 0.0, 1.0), 100.0, "速率 0 视为不限速");
}

#[test]
fn unknown_soc_units_share_like_average_under_balancing() {
    // 有 SOC 的单元按放电偏向高 SOC 加权；无 SOC 的单元（如声明无电池数据）用两者的平均系数，
    // 即按容量分得应有的一份，既不被抬到高 SOC 单元的位置，也不被压到接近 0。
    let units = [
        unit(100.0, 100.0, 90.0),
        unit(100.0, 100.0, 20.0),
        UnitInput {
            soc: None,
            ..unit(100.0, 100.0, 50.0)
        },
    ];
    let a = allocate_p(150.0, &units, &params(0));
    check_invariants(150.0, &units, &a);
    // 系数：90% → 81，20% → 11，无 SOC → (81 + 11) / 2 = 46；三者容量相同。
    let total = 81.0 + 11.0 + 46.0;
    assert!(
        (a.alloc[2] - 150.0 * 46.0 / total).abs() < EPS,
        "{:?}",
        a.alloc
    );
    let soc_share: f64 = a.alloc[0] + a.alloc[1];
    assert!((soc_share - 150.0 * 92.0 / total).abs() < EPS);
    assert!(a.alloc[0] > a.alloc[2] && a.alloc[2] > a.alloc[1]);

    // 均衡禁用时一律按容量比例。
    let a = allocate_p(150.0, &units, &params(DISABLE));
    assert!(a.alloc.iter().all(|v| (*v - 50.0).abs() < EPS));
}
