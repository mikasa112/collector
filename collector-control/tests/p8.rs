//! P8：协控器点位（1001–1012、1101–1104、1203–1204、1401–1403、2001–2006、单元偏移 9/11/12）
//! 与“未映射可充/可放按额定”。

use chrono::NaiveDate;
use collector_control::emu::{EmuTable, station_pf};
use collector_control::energy::Energy;
use collector_control::model::Health;
use serde_json::{Value, json};

mod common;
use common::*;

fn unit_full(id: &str, dev: &str) -> Value {
    let mut u = unit_json(id, dev);
    let p = u["points"].as_object_mut().unwrap();
    for k in [
        "freq",
        "v_ab",
        "v_bc",
        "v_ca",
        "i_a",
        "i_b",
        "i_c",
        "dc_v",
        "dc_i",
        "dc_p",
        "q_max_cap",
        "q_max_ind",
        "grid_v_unbalance",
        "out_v_unbalance",
        "out_i_unbalance",
        "e_chg_total",
        "e_dis_total",
    ] {
        p.insert(k.into(), json!(k));
    }
    p.insert(
        "work_state".into(),
        json!({"key": "ws", "stopped": [0], "standby": [1], "running": [2, 3], "fault": [9]}),
    );
    u
}

fn elec(r: &mut Rig, dev: &str, v: f64, i: f64, dcv: f64, ws: f64) {
    r.sim.set(
        dev,
        &[
            ("freq", 50.0 + v / 10_000.0),
            ("v_ab", v),
            ("v_bc", v + 1.0),
            ("v_ca", v + 2.0),
            ("i_a", i),
            ("i_b", i),
            ("i_c", i),
            ("dc_v", dcv),
            ("dc_i", 10.0),
            ("dc_p", 8.0),
            ("q_max_cap", -30.0), // 设备报负数也按幅值
            ("q_max_ind", 40.0),
            ("grid_v_unbalance", v / 100.0),
            ("out_v_unbalance", 1.0),
            ("out_i_unbalance", 2.0),
            ("e_chg_total", 100.0),
            ("e_dis_total", 90.0),
            ("ws", ws),
        ],
    );
}

fn rig2() -> Rig {
    let mut r = Rig::new(config_with(
        vec![unit_full("u1", "d1"), unit_full("u2", "d2")],
        json!({}),
    ));
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r
}

fn val(pts: &[collector_core::core::point::DataPoint], id: u32) -> Option<f64> {
    let p = pts
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("{id}"));
    (!p.quality.is_bad()).then(|| p.value.as_f64().unwrap())
}

#[test]
fn station_electrical_points_follow_aggregation_rules() {
    let mut r = rig2();
    elec(&mut r, "d1", 400.0, 100.0, 700.0, 2.0);
    elec(&mut r, "d2", 410.0, 50.0, 760.0, 2.0);
    r.sim.set("d1", &[("p", 60.0), ("q", 30.0)]);
    r.sim.set("d2", &[("p", 60.0), ("q", 50.0)]);
    let table = EmuTable::new(&r.sampler_config());
    let (st, _) = r.step(0);
    let pts = table.render(&st);
    assert_eq!(val(&pts, 1002), Some(405.0), "线电压平均");
    assert_eq!(val(&pts, 1005), Some(150.0), "相电流求和");
    assert_eq!(val(&pts, 1008), Some(730.0), "直流电压中位数（两台取均值）");
    assert_eq!(val(&pts, 1009), Some(20.0));
    assert_eq!(val(&pts, 1010), Some(16.0));
    let s = 120.0_f64.hypot(80.0);
    assert!(
        (val(&pts, 1012).unwrap() - s).abs() < 1e-9,
        "视在功率由站 P、Q 推导"
    );
    assert!(
        (val(&pts, 1011).unwrap() - 120.0 / s).abs() < 1e-9,
        "感性为正"
    );
    assert_eq!(val(&pts, 1203), Some(60.0), "容性能力取幅值求和");
    assert_eq!(val(&pts, 1204), Some(80.0));
    assert_eq!(val(&pts, 1401), Some(4.1), "不平衡度取最大");
    assert_eq!(val(&pts, 3111), Some(30.0), "单元偏移 11");
    assert_eq!(val(&pts, 3212), Some(40.0), "单元偏移 12");

    // 求和类：一台缺值则无效；平均类：只统计有值的。
    r.sim.set("d2", &[("i_a", f64::NAN)]);
    let (st, _) = r.step(100);
    assert_eq!(st.totals.elec.i_a, None);
    assert_eq!(st.totals.elec.v_ab, Some(405.0));
}

#[test]
fn power_factor_sign_follows_reactive_power() {
    assert_eq!(station_pf(Some(80.0), Some(60.0)), Some(0.8));
    assert_eq!(
        station_pf(Some(-80.0), Some(-60.0)),
        Some(-0.8),
        "容性为负，充电不影响符号"
    );
    assert_eq!(station_pf(Some(100.0), Some(0.0)), Some(1.0));
    assert_eq!(station_pf(Some(0.0), Some(0.0)), None, "S = 0 无效");
    assert_eq!(station_pf(None, Some(1.0)), None);
}

#[test]
fn work_state_flags_classify_running_units_by_power() {
    let mut r = rig2();
    elec(&mut r, "d1", 400.0, 0.0, 700.0, 2.0);
    elec(&mut r, "d2", 400.0, 0.0, 700.0, 1.0); // 待机
    r.sim.set("d1", &[("p", 50.0)]);
    let table = EmuTable::new(&r.sampler_config());
    let (st, _) = r.step(0);
    let pts = table.render(&st);
    assert_eq!(
        [2001, 2002, 2003, 2004, 2005, 2006].map(|id| val(&pts, id)),
        [
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(1.0),
            Some(0.0),
            Some(0.0)
        ]
    );
    assert_eq!(val(&pts, 3109), Some(3.0), "u1 放电");
    assert_eq!(val(&pts, 3209), Some(1.0), "u2 待机");

    // 运行但功率在阈值内（1% × 100 kW = 1 kW）→ 零功率；未知状态值 → 该单元不计。
    r.sim.set("d1", &[("p", 0.5)]);
    r.sim.set("d2", &[("ws", 7.0), ("run", 0.0)]);
    let (st, _) = r.step(100);
    let pts = table.render(&st);
    assert_eq!(val(&pts, 3109), Some(4.0));
    assert_eq!(val(&pts, 3209), None, "未列出的原始值视为未知");
    assert_eq!(val(&pts, 2006), Some(1.0));

    // 故障优先；充电。
    r.sim.set("d1", &[("p", -20.0)]);
    r.sim.set("d2", &[("ws", 9.0)]);
    let (st, _) = r.step(200);
    let pts = table.render(&st);
    assert_eq!(val(&pts, 2003), Some(1.0));
    assert_eq!(val(&pts, 2005), Some(1.0));
    assert_eq!(val(&pts, 3209), Some(5.0));
    assert_eq!(
        st.units[1].health,
        Health::Online,
        "工作状态的故障值只影响遥信，不改健康"
    );
}

#[test]
fn work_state_falls_back_to_run_state_and_is_invalid_without_units() {
    // 没有 work_state 时用运行状态点。
    let mut r = Rig::new(config(1));
    r.sim.unit("d1", -30.0, true);
    let (st, _) = r.step(0);
    let w = st.totals.work.unwrap();
    assert!(w.charging && !w.zero_power);
    // 单元离线：没有可统计的单元，2001–2006 无效。
    let mut r = Rig::new(config(1));
    let (st, _) = r.step(0);
    assert_eq!(st.totals.work, None);
}

#[test]
fn energy_accumulates_positive_increments_and_survives_counter_reset() {
    let mut r = rig2();
    let d1 = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
    let mut e = Energy::default();
    let feed = |r: &mut Rig, e: &mut Energy, c1: f64, c2: f64, day| {
        r.sim
            .set("d1", &[("e_chg_total", c1), ("e_dis_total", 0.0)]);
        r.sim
            .set("d2", &[("e_chg_total", c2), ("e_dis_total", 0.0)]);
        let (st, _) = r.step(0);
        e.update(&st, day);
        e.totals(true)
    };
    // 首次：以读数之和为初值，日电量从 0 起。
    let t = feed(&mut r, &mut e, 100.0, 200.0, d1);
    assert_eq!((t.chg_total, t.chg_day), (Some(300.0), Some(0.0)));
    let t = feed(&mut r, &mut e, 110.0, 205.0, d1);
    assert_eq!((t.chg_total, t.chg_day), (Some(315.0), Some(15.0)));
    // u1 计数器回退（换表）：重置基准，站累计不回退。
    let t = feed(&mut r, &mut e, 3.0, 205.0, d1);
    assert_eq!((t.chg_total, t.chg_day), (Some(315.0), Some(15.0)));
    let t = feed(&mut r, &mut e, 5.0, 205.0, d1);
    assert_eq!(t.chg_total, Some(317.0));
    // 跨日：日电量清零。
    let t = feed(&mut r, &mut e, 6.0, 206.0, d1.succ_opt().unwrap());
    assert_eq!((t.chg_total, t.chg_day), (Some(319.0), Some(2.0)));

    // 离线期间不累加，恢复后一次补上。
    r.sim.set("d2", &[("fault", f64::NAN)]); // 质量不可用 → 离线
    let (st, _) = r.step(0);
    assert_eq!(st.units[1].health, Health::Offline);
    r.sim.set("d1", &[("e_chg_total", 6.0)]);
    e.update(&st, d1.succ_opt().unwrap());
    r.sim.set("d2", &[("fault", 0.0), ("e_chg_total", 216.0)]);
    let (st, _) = r.step(0);
    e.update(&st, d1.succ_opt().unwrap());
    assert_eq!(e.totals(true).chg_total, Some(329.0));

    // 状态可序列化（持久化），没有计数器的站对外无效。
    let back: Energy = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
    assert_eq!(back, e);
    assert_eq!(e.totals(false).chg_total, None);
}

#[test]
fn missing_capability_points_mean_rated_power() {
    let mut u = unit_json("u1", "d1");
    let p = u["points"].as_object_mut().unwrap();
    p.remove("p_max_dis");
    p.remove("p_max_chg");
    let mut only_dis = unit_json("u2", "d2");
    only_dis["points"]
        .as_object_mut()
        .unwrap()
        .remove("p_max_chg");
    only_dis["capabilities"]["charge"] = json!(false);
    let cfg = config_with(vec![u, only_dis], json!({}));
    cfg.validate(&["d1", "d2"].into_iter().map(String::from).collect())
        .unwrap();
    let mut r = Rig::new(cfg);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("d1", &[("pmd", 5.0), ("pmc", 5.0)]); // 未映射，不应被读到
    let (st, _) = r.step(0);
    assert_eq!(
        (st.units[0].p_max_dis, st.units[0].p_max_chg),
        (Some(100.0), Some(100.0))
    );
    assert_eq!(st.units[1].p_max_chg, Some(0.0), "不具备充电能力为 0");
    assert_eq!(st.totals.p_max_dis, Some(100.0 + 100.0));

    r.write(collector_control::command::WritePoint::RunCmd, 1.0, 0);
    r.write(collector_control::command::WritePoint::PSet, -150.0, 0);
    let (st, _) = r.step(100);
    assert_eq!(st.units[0].p_alloc, Some(-100.0), "按额定充满，u2 不能充电");
    assert_eq!(st.control.target_p_unallocated, Some(-50.0));
}

#[test]
fn work_state_config_is_validated() {
    let devs: std::collections::HashSet<String> = ["d1".to_string()].into_iter().collect();
    for (ws, why) in [
        (json!({"key": "ws"}), "至少列出一个"),
        (
            json!({"key": "ws", "stopped": [0], "running": [0]}),
            "多个状态",
        ),
        (json!({"key": "", "stopped": [0]}), "key 不能为空"),
    ] {
        let mut u = unit_json("u1", "d1");
        u["points"]["work_state"] = ws;
        let err = config_with(vec![u], json!({}))
            .validate(&devs)
            .unwrap_err()
            .to_string();
        assert!(err.contains(why), "{err}");
    }
    let err = config_with(vec![unit_json("u1", "d1")], json!({"zero_power_pct": 120}))
        .validate(&devs)
        .unwrap_err()
        .to_string();
    assert!(err.contains("zero_power_pct"), "{err}");
}

#[test]
fn run_mode_4_is_no_longer_accepted() {
    use collector_control::model::RunMode;
    assert_eq!(RunMode::from_f64(4.0), None);
    assert_eq!(RunMode::from_f64(5.0), Some(RunMode::Vsg));
    assert_eq!(RunMode::from_f64(2.0), Some(RunMode::ConstantVoltage));
}

#[tokio::test]
async fn energy_state_round_trips_through_store() {
    let store = memory_store().await;
    assert_eq!(store.load_energy().await.unwrap(), None);
    let mut e = Energy {
        chg_total: Some(12.5),
        ..Energy::default()
    };
    e.last.insert("u1".into(), [Some(12.5), None]);
    store.save_energy(&e).await.unwrap();
    assert_eq!(store.load_energy().await.unwrap(), Some(e));
}

#[test]
fn line_voltage_is_derived_from_phase_voltages_when_not_mapped() {
    use collector_control::input::line_voltage;
    // 平衡：√3 × 相电压
    let v = line_voltage(238.0, 238.0).unwrap();
    assert!((v - 238.0 * 3f64.sqrt()).abs() < 1e-9, "{v}");
    // 幅值不平衡、相角 120°：√(x² + y² + xy)
    assert!(
        (line_voltage(230.0, 240.0).unwrap()
            - (230f64.powi(2) + 240f64.powi(2) + 230.0 * 240.0).sqrt())
        .abs()
            < 1e-9
    );
    assert_eq!(line_voltage(-1.0, 230.0), None);

    let mut u = unit_json("u1", "d1");
    let p = u["points"].as_object_mut().unwrap();
    p.insert("v_a".into(), json!("va"));
    p.insert("v_b".into(), json!("vb"));
    p.insert("v_c".into(), json!("vc"));
    p.insert("v_ca".into(), json!("vca")); // CA 直接映射，优先于推算
    let mut r = Rig::new(config_with(vec![u], json!({})));
    r.sim.unit("d1", 0.0, true);
    r.sim.set(
        "d1",
        &[
            ("va", 238.0),
            ("vb", 238.0),
            ("vc", f64::NAN),
            ("vca", 401.0),
        ],
    );
    let (st, _) = r.step(0);
    let e = &st.units[0].elec;
    assert!((e.v_ab.unwrap() - 238.0 * 3f64.sqrt()).abs() < 1e-9);
    assert_eq!(e.v_bc, None, "C 相电压不可用，BC 无法推算");
    assert_eq!(e.v_ca, Some(401.0));
    assert!((st.totals.elec.v_ab.unwrap() - 412.228).abs() < 1e-3);
}

#[test]
fn setpoints_are_rounded_and_negative_zero_is_normalized() {
    use collector_control::controller::device_value;
    assert_eq!(device_value(24.910517875), 24.911);
    assert_eq!(device_value(-0.0).to_bits(), 0.0f64.to_bits());
    assert_eq!(device_value(-0.0001).to_bits(), 0.0f64.to_bits());
    assert_eq!(device_value(125.0), 125.0);

    // 爬坡中间值经 p_set（scale 0.1）换算后也只保留 3 位小数。
    let mut r = Rig::new(config(1));
    r.sim.unit("d1", 0.0, true);
    r.step(0);
    r.write(collector_control::command::WritePoint::PowerRamp, 7.0, 0);
    r.write(collector_control::command::WritePoint::PSet, 50.0, 0);
    let (_, out) = r.step(333);
    let v = get(&sent(&out), "d1", "pset").unwrap();
    assert_eq!(v, (v * 1000.0).round() / 1000.0, "{v}");
}

#[test]
fn slow_acquisition_relative_to_stale_timeout_is_a_blocker() {
    use collector_control::input::Sampler;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let cfg = Arc::new(config_with(
        vec![unit_json("u1", "d1")],
        json!({"stale_after_ms": 150, "sample_interval_ms": 50}),
    ));
    let mut sim = Sim::new();
    let mut sampler = Sampler::new(Arc::clone(&cfg));
    // 设备每 ~100ms 采集一次：2 × 100 > 150，应报阻碍。
    let mut st = None;
    for _ in 0..5 {
        sim.unit("d1", 0.0, true);
        st = Some(sampler.sample(&sim.center, Instant::now()));
        std::thread::sleep(Duration::from_millis(100));
    }
    let st = st.unwrap();
    assert!(
        st.auto_blockers
            .iter()
            .any(|b| b.contains("实际采集周期") && b.contains("d1")),
        "{:?}",
        st.auto_blockers
    );
    assert!(!st.auto_permitted);

    // 过期时长足够大时不报。
    let cfg = Arc::new(config_with(
        vec![unit_json("u1", "d1")],
        json!({"stale_after_ms": 1000, "sample_interval_ms": 50}),
    ));
    let mut sim = Sim::new();
    let mut sampler = Sampler::new(cfg);
    let mut st = None;
    for _ in 0..5 {
        sim.unit("d1", 0.0, true);
        st = Some(sampler.sample(&sim.center, Instant::now()));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(st.unwrap().auto_permitted);
}
