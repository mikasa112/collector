//! P3：协调分配与爬坡在控制器中的行为。分配器本身的性质见 allocate.rs。

use collector_control::allocate::balance_bits::*;
use collector_control::command::WritePoint;
use collector_control::model::CmdStatus;
use serde_json::json;

mod common;
use common::*;

/// 不限速的装置，便于只看分配。
fn rig(n: usize) -> Rig {
    let mut r = Rig::new(config(n));
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r
}

fn alloc_of(st: &collector_control::model::StationState) -> Vec<f64> {
    st.units
        .iter()
        .map(|u| u.p_alloc.unwrap_or(f64::NAN))
        .collect()
}

#[test]
fn station_ramp_limits_rate_and_confirms_only_at_target() {
    let mut r = Rig::new(config(2)); // 默认速率 = 200 kW/s
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.step(0);
    r.write(WritePoint::PowerRamp, 100.0, 0); // 100 kW/s
    r.write(WritePoint::PSet, 150.0, 0);
    let (st, _) = r.step(500);
    assert!(
        (st.control.target_p.unwrap() - 50.0).abs() < 1e-9,
        "0.5 s × 100 kW/s"
    );
    assert_eq!(
        st.control.cmd_last_status,
        CmdStatus::Executing,
        "爬坡途中保持执行中"
    );
    let (st, out) = r.step(1000);
    assert!((st.control.target_p.unwrap() - 100.0).abs() < 1e-9);
    assert!(!out.is_empty(), "爬坡每一步都下发，不被调节周期挡住");
    let (st, _) = r.step(2000);
    assert_eq!(st.control.target_p, Some(150.0));
    r.sim.unit("d1", 75.0, true);
    r.sim.unit("d2", 75.0, true);
    let (st, _) = r.step(2100);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Confirmed);

    // 反向同样受限：150 → -50，1 秒只走 100
    r.write(WritePoint::PSet, -50.0, 2100);
    let (st, _) = r.step(3100);
    assert!((st.control.target_p.unwrap() - 50.0).abs() < 1e-9);
}

#[test]
fn protection_and_stop_bypass_the_ramp() {
    let mut r = Rig::new(config(1));
    r.sim.unit("d1", 0.0, true);
    r.step(0);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.write(WritePoint::PSet, 80.0, 0);
    r.step(0);
    r.write(WritePoint::PowerRamp, 10.0, 0); // 很慢
    r.write(WritePoint::EStop, 1.0, 100);
    let (st, out) = r.step(100);
    assert_eq!(st.control.target_p, Some(0.0), "急停立即归零");
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));

    let mut r = Rig::new(config(1));
    r.sim.unit("d1", 0.0, true);
    r.step(0);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.write(WritePoint::PSet, 80.0, 0);
    r.step(0);
    r.write(WritePoint::PowerRamp, 10.0, 0);
    r.write(WritePoint::RunCmd, 0.0, 100);
    let (st, _) = r.step(100);
    assert_eq!(st.control.target_p, Some(0.0), "停机立即归零");
}

#[test]
fn soc_balance_is_applied_through_the_controller() {
    let mut r = rig(2);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("d1", &[("soc", 80.0)]);
    r.sim.set("d2", &[("soc", 30.0)]);
    r.step(0);
    r.write(WritePoint::PSet, 100.0, 0);
    let (st, _) = r.step(0);
    let a = alloc_of(&st);
    assert!(a[0] > a[1], "默认启用均衡，放电偏向高 SOC: {a:?}");
    r.write(WritePoint::SocBalanceCtrl, DISABLE as f64, 100);
    let (st, _) = r.step(100);
    let a = alloc_of(&st);
    assert!((a[0] - a[1]).abs() < 1e-9, "禁用后按容量等比例: {a:?}");
}

#[test]
fn trickle_soh_and_efficiency_bits_take_effect() {
    let mut r = rig(3);
    for d in ["d1", "d2", "d3"] {
        r.sim.unit(d, 0.0, true);
    }
    r.sim.set("d1", &[("soc", 15.0)]); // 放电涓流区：能力减半
    r.step(0);
    r.write(WritePoint::SocBalanceCtrl, (TRICKLE | DEADBAND) as f64, 0);
    r.write(WritePoint::SocBalanceDeadband, 100.0, 0); // 只看涓流，不做 SOC 均衡
    r.write(WritePoint::TrickleDisSoc, 20.0, 0);
    r.write(WritePoint::PSet, 250.0, 0);
    let (st, _) = r.step(0);
    let a = alloc_of(&st);
    assert!(
        (a[0] - 50.0).abs() < 1e-6,
        "SOC 15% 在 10%–20% 之间，可放 50: {a:?}"
    );
    assert!((a[1] - 100.0).abs() < 1e-6 && (a[2] - 100.0).abs() < 1e-6);

    // 效率优化：60 kW 只用一台
    r.write(
        WritePoint::SocBalanceCtrl,
        (EFFICIENCY | DEADBAND) as f64,
        100,
    );
    r.write(WritePoint::PSet, 60.0, 100);
    let (st, _) = r.step(100);
    let used = alloc_of(&st).iter().filter(|v| **v != 0.0).count();
    assert_eq!(used, 1, "{:?}", alloc_of(&st));
}

#[test]
fn soh_point_is_sampled_and_weights_allocation() {
    let mut u1 = unit_json("u1", "d1");
    let mut u2 = unit_json("u2", "d2");
    u1["points"]["soh"] = json!("soh");
    u2["points"]["soh"] = json!("soh");
    let mut r = Rig::new(config_with(vec![u1, u2], json!({})));
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("d1", &[("soh", 100.0)]);
    r.sim.set("d2", &[("soh", 50.0)]);
    let (st, _) = r.step(0);
    assert_eq!(st.units[1].soh, Some(50.0));
    assert_eq!(st.totals.soh, Some(75.0));
    r.write(WritePoint::SocBalanceCtrl, SOH as f64, 0);
    r.write(WritePoint::PSet, 90.0, 0);
    let (st, _) = r.step(0);
    let a = alloc_of(&st);
    assert!(
        (a[0] - 60.0).abs() < 1e-6 && (a[1] - 30.0).abs() < 1e-6,
        "{a:?}"
    );
}

#[test]
fn pq_priority_modes() {
    let setup = |prio: f64| {
        let mut r = rig(1);
        r.sim.unit("d1", 0.0, true);
        r.step(0);
        r.write(WritePoint::PqPriority, prio, 0);
        r.write(WritePoint::PSet, 80.0, 0);
        r.write(WritePoint::QSet, 80.0, 0);
        let (st, _) = r.step(0);
        (st.units[0].p_alloc.unwrap(), st.units[0].q_alloc.unwrap())
    };
    // S = 100
    let (p, q) = setup(1.0);
    assert!(
        (p - 80.0).abs() < 1e-6 && (q - 60.0).abs() < 1e-6,
        "有功优先: {p} {q}"
    );
    let (p, q) = setup(2.0);
    assert!(
        (q - 80.0).abs() < 1e-6 && (p - 60.0).abs() < 1e-6,
        "无功优先: {p} {q}"
    );
    let (p, q) = setup(0.0);
    assert!((p - q).abs() < 1e-6, "按比例保持 P:Q");
    assert!((p.hypot(q) - 100.0).abs() < 1e-6, "按比例缩到 S: {p} {q}");
}

#[test]
fn fault_takeover_is_immediate_even_with_ramp() {
    let mut r = Rig::new(config(2));
    r.write(WritePoint::PowerRamp, 10.0, 0); // 很慢的爬坡
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.step(0);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.write(WritePoint::PSet, 100.0, 0);
    r.step(0);
    r.write(WritePoint::PowerRamp, 10.0, 0);
    r.sim.set("d2", &[("fault", 1.0)]);
    let (st, out) = r.step(100);
    let m = sent(&out);
    assert_eq!(get(&m, "d2", "pset"), Some(0.0));
    assert_eq!(
        get(&m, "d1", "pset"),
        Some(1000.0),
        "站目标不变，接管不受爬坡限制"
    );
    assert_eq!(st.control.target_p, Some(100.0));
}

#[test]
fn default_trickle_thresholds_are_inside_default_soc_limits() {
    let mut r = rig(1);
    r.sim.unit("d1", 0.0, true);
    r.sim.set("d1", &[("soc", 15.0)]);
    r.step(0);
    r.write(WritePoint::SocBalanceCtrl, TRICKLE as f64, 0);
    r.write(WritePoint::PSet, 100.0, 0);
    let (st, _) = r.step(0);
    assert_eq!(st.control.trickle_dis_soc, 20.0);
    assert!(st.control.trickle_dis_soc > st.control.soc_min);
    assert!(st.control.trickle_chg_soc < st.control.soc_max);
    // (15 − 10) / (20 − 10) = 0.5
    assert!(
        (st.units[0].p_alloc.unwrap() - 50.0).abs() < 1e-6,
        "默认参数下涓流生效"
    );
}
