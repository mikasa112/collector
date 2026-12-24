//! P4：防逆流、一次调频、AGC、AVC。
//!
//! 并网点电表用 `meter` 设备模拟：`gp` 有功（送电为正）、`hz` 频率。

use collector_control::command::WritePoint;
use collector_control::config::ControlConfig;
use collector_control::model::Authority;
use serde_json::json;

mod common;
use common::*;

/// 两台 100 kW 单元 + 并网点电表，不限速。
fn grid_config(extra: serde_json::Value) -> ControlConfig {
    let mut cfg = config_with(vec![unit_json("u1", "d1"), unit_json("u2", "d2")], extra);
    cfg.grid = Some(
        serde_json::from_value(json!({
            "device": "meter", "p": "gp", "freq": "hz", "sign_confirmed": true
        }))
        .unwrap(),
    );
    cfg
}

fn grid_rig(extra: serde_json::Value) -> Rig {
    let mut r = Rig::new(grid_config(extra));
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("meter", &[("gp", -500.0), ("hz", 50.0)]);
    r
}

/// 并网点出现一次新采样（采样器以 DataCenter 的采集时间为准，所以需要真实地间隔）。
fn meter(r: &mut Rig, gp: f64, hz: f64) {
    std::thread::sleep(std::time::Duration::from_millis(2));
    r.sim.set("meter", &[("gp", gp), ("hz", hz)]);
}

// ---------------------------------------------------------------- 一次调频

#[test]
fn pfr_adds_power_outside_deadband_on_top_of_setpoint() {
    let mut r = grid_rig(json!({}));
    r.step(0);
    r.write(WritePoint::PfrEnable, 1.0, 0);
    r.write(WritePoint::PSet, 50.0, 0);
    let (st, _) = r.step(0);
    assert!(!st.control.pfr_active);
    assert_eq!(st.control.target_p, Some(50.0));

    // 49.85 Hz：扣死区 0.12 Hz → 0.12 / (50 × 3%) × 200 = 16 kW
    meter(&mut r, -500.0, 49.85);
    let (st, _) = r.step(100);
    assert!(st.control.pfr_active);
    assert!((st.control.pfr_delta.unwrap() - 16.0).abs() < 1e-6);
    assert!((st.control.target_p.unwrap() - 66.0).abs() < 1e-6);

    // 大频差限幅 10% × 200 = 20
    meter(&mut r, -500.0, 49.0);
    let (st, _) = r.step(200);
    assert!((st.control.pfr_delta.unwrap() - 20.0).abs() < 1e-6);

    // 退出后回到给定
    r.write(WritePoint::PfrEnable, 0.0, 300);
    let (st, _) = r.step(300);
    assert!(!st.control.pfr_active);
    assert_eq!(st.control.target_p, Some(50.0));
}

#[test]
fn pfr_works_from_standby_and_is_not_ramped() {
    let mut r = grid_rig(json!({}));
    r.step(0);
    r.write(WritePoint::PowerRamp, 1.0, 0); // 1 kW/s，极慢
    r.write(WritePoint::PfrEnable, 1.0, 0);
    meter(&mut r, -500.0, 50.25); // 高频，充电
    let (st, _) = r.step(100);
    assert!(
        (st.control.target_p.unwrap() + 20.0).abs() < 1e-6,
        "调频不受爬坡限制: {:?}",
        st.control.target_p
    );
}

#[test]
fn pfr_requires_confirmed_grid_sign() {
    let mut cfg = grid_config(json!({}));
    cfg.grid.as_mut().unwrap().sign_confirmed = false;
    let mut r = Rig::new(cfg);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("meter", &[("gp", -500.0), ("hz", 49.5)]);
    r.write(WritePoint::PfrEnable, 1.0, 0);
    let (st, _) = r.step(0);
    assert!(!st.control.pfr_active, "符号未确认不动作");
}

// ---------------------------------------------------------------- 防逆流

#[test]
fn antireflux_caps_discharge_so_grid_does_not_export() {
    // 固定裕度 5 kW，不按负荷变化率加裕度，便于计算。
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 5.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::PSet, 150.0, 0);
    // 负荷 80 kW：储能 0 时并网点取电 80
    meter(&mut r, -80.0, 50.0);
    let (st, _) = r.step(100);
    // 储能最多放 0 + (0 − 5 − (−80)) = 75
    assert!(st.control.antireflux_active);
    assert!(
        (st.control.target_p.unwrap() - 75.0).abs() < 1e-6,
        "{:?}",
        st.control.target_p
    );
    assert!((st.control.antireflux_derate.unwrap() - 75.0).abs() < 1e-6);
    assert_eq!(st.control.antireflux_margin, Some(5.0));
}

#[test]
fn antireflux_holds_limit_between_meter_samples() {
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 5.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::PSet, 150.0, 0);
    meter(&mut r, -80.0, 50.0);
    let (st, _) = r.step(100);
    assert!((st.control.target_p.unwrap() - 75.0).abs() < 1e-6);
    // 储能已经跟随到 75，但电表还没刷新（仍是 −80 的旧读数）。若每个周期重算，
    // 会算出 75 + 75 = 150，造成过调。
    r.sim.set("d1", &[("p", 37.5)]);
    r.sim.set("d2", &[("p", 37.5)]);
    let (st, _) = r.step(300);
    assert!(
        (st.control.target_p.unwrap() - 75.0).abs() < 1e-6,
        "电表未刷新时保持上限"
    );
    // 电表刷新：负荷仍 80，并网点取电 5 → 上限 75 + (0 − 5 + 5) = 75，稳定
    meter(&mut r, -5.0, 50.0);
    let (st, _) = r.step(500);
    assert!((st.control.target_p.unwrap() - 75.0).abs() < 1e-6);
}

#[test]
fn antireflux_forces_charging_when_local_generation_exports() {
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 0.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    // 给定 0，但光伏使并网点送电 30
    meter(&mut r, 30.0, 50.0);
    let (st, _) = r.step(100);
    assert!(
        (st.control.target_p.unwrap() + 30.0).abs() < 1e-6,
        "转为充电吸收: {:?}",
        st.control.target_p
    );
}

#[test]
fn antireflux_limit_allows_configured_export() {
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 0.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::AntirefluxLimit, 20.0, 0);
    r.write(WritePoint::PSet, 150.0, 0);
    meter(&mut r, -80.0, 50.0);
    let (st, _) = r.step(100);
    assert!(
        (st.control.target_p.unwrap() - 100.0).abs() < 1e-6,
        "允许送电 20：80 + 20"
    );
}

#[test]
fn antireflux_margin_grows_with_meter_period() {
    // 默认：固定 1% × 200 = 2，负荷变化率 5% × 200 = 10 kW/s
    let mut r = grid_rig(json!({}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    meter(&mut r, -80.0, 50.0);
    std::thread::sleep(std::time::Duration::from_millis(300));
    meter(&mut r, -80.0, 50.0);
    let (st, _) = r.step(100);
    let m = st.control.antireflux_margin.unwrap();
    // 采集周期 ≈ 300 ms，控制周期 50 ms → 2 + 10 × 0.35 ≈ 5.5
    assert!(m > 4.5 && m < 8.0, "裕度随采集周期增大: {m}");
}

#[test]
fn antireflux_overrides_pfr_and_both_stop_without_grid_data() {
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 0.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::PfrEnable, 1.0, 0);
    r.write(WritePoint::PSet, 10.0, 0);
    meter(&mut r, -15.0, 49.5); // 低频想多放 20，但负荷只有 15
    let (st, _) = r.step(100);
    assert!(st.control.pfr_active && st.control.antireflux_active);
    assert!(
        (st.control.target_p.unwrap() - 15.0).abs() < 1e-6,
        "防逆流优先: {:?}",
        st.control.target_p
    );

    // 电表失效 → 安全清零，两项功能都不再起作用
    r.sim.center.ingest(
        "meter",
        vec![collector_core::core::point::DataPoint::comm_status(true)],
    );
    let (st, _) = r.step(200);
    assert!(st.control.safe_zero_active);
    assert!(!st.control.pfr_active && !st.control.antireflux_active);
    assert_eq!(st.control.target_p, Some(0.0));
}

// ---------------------------------------------------------------- AGC / AVC

#[test]
fn agc_and_avc_are_active_only_while_remote_setpoints_are_fresh() {
    let mut r = grid_rig(json!({}));
    r.step(0);
    r.write(WritePoint::AgcEnable, 1.0, 0);
    r.write(WritePoint::AvcEnable, 1.0, 0);
    let (st, _) = r.step(0);
    assert!(!st.control.agc_active, "投入但还在本地控制权");

    r.write(WritePoint::Authority, 1.0, 0);
    let (st, _) = r.step(0);
    assert_eq!(st.control.authority, Authority::Remote);
    assert!(!st.control.agc_active, "还没收到主站给定");

    r.write(WritePoint::PSet, 60.0, 100);
    let (st, _) = r.step(100);
    assert!(st.control.agc_active && !st.control.avc_active);
    assert_eq!(st.control.target_p, Some(60.0));

    r.write(WritePoint::QSet, 30.0, 200);
    let (st, _) = r.step(200);
    assert!(st.control.avc_active);
    assert!((st.control.target_q.unwrap() - 30.0).abs() < 1e-6);

    // 超时（3000 ms）：给定回退为 0，两项都不再起作用
    let (st, _) = r.step(3300);
    assert!(!st.control.agc_active && !st.control.avc_active);
    assert_eq!(st.control.target_p, Some(0.0));
}

#[test]
fn agc_target_still_subject_to_antireflux() {
    let mut r = grid_rig(json!({"antireflux": {"margin_kw": 0.0, "load_rate_kw_s": 0.0}}));
    r.step(0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::AgcEnable, 1.0, 0);
    r.write(WritePoint::Authority, 1.0, 0);
    r.write(WritePoint::PSet, 150.0, 0);
    meter(&mut r, -40.0, 50.0);
    let (st, _) = r.step(100);
    assert!(st.control.agc_active);
    assert!((st.control.target_p.unwrap() - 40.0).abs() < 1e-6);
}

// ---------------------------------------------------------------- 没有关口电表

fn sample_of(cfg: ControlConfig) -> collector_control::model::StationState {
    let center = collector_core::center::DataCenter::new(1);
    collector_control::input::Sampler::new(std::sync::Arc::new(cfg))
        .sample(&center, std::time::Instant::now())
}

#[test]
fn without_grid_meter_meter_dependent_writes_are_rejected_at_entry() {
    use collector_control::command::check_grid_meter;
    let st = sample_of(config(1)); // 不配 grid
    assert!(st.grid.is_none());
    let rejected = |p, v| check_grid_meter(p, v, &st).is_err();
    // 投入、生效方向拒绝
    assert!(rejected(WritePoint::AntirefluxEnable, 1.0));
    assert!(rejected(WritePoint::PfrEnable, 1.0));
    assert!(rejected(WritePoint::DemandLimit, 300.0));
    assert!(rejected(WritePoint::AutoStrategy, 3.0));
    // 退出、清零、其他策略允许（用于清理旧的已保存状态）
    assert!(!rejected(WritePoint::AntirefluxEnable, 0.0));
    assert!(!rejected(WritePoint::PfrEnable, 0.0));
    assert!(!rejected(WritePoint::DemandLimit, 0.0));
    assert!(!rejected(WritePoint::AutoStrategy, 2.0));
    // 不依赖电表的写入不受影响
    assert!(!rejected(WritePoint::PSet, 50.0));
    assert!(!rejected(WritePoint::AgcEnable, 1.0));
}

#[test]
fn with_grid_meter_nothing_is_rejected_by_the_meter_check() {
    use collector_control::command::check_grid_meter;
    let st = sample_of(grid_config(json!({})));
    for (p, v) in [
        (WritePoint::AntirefluxEnable, 1.0),
        (WritePoint::PfrEnable, 1.0),
        (WritePoint::DemandLimit, 300.0),
        (WritePoint::AutoStrategy, 3.0),
    ] {
        assert!(check_grid_meter(p, v, &st).is_ok(), "{p:?}");
    }
}

#[test]
fn admission_rejects_pfr_without_meter_with_clear_reason() {
    use collector_core::command::{AdmissionPolicy, Command, CommandError, Origin};
    use collector_core::core::point::{DownDataPoint, Val};
    let mut st = sample_of(config(1));
    st.control.ready = true;
    let (_tx, rx) = tokio::sync::watch::channel(std::sync::Arc::new(st));
    let policy = collector_control::command::EmuAdmission::new(rx);
    let cmd = Command {
        device: "emu".into(),
        point: DownDataPoint::by_id(5102, Val::F64(1.0)),
    };
    match policy.check(Origin::Api, &cmd) {
        Err(CommandError::Rejected(msg)) => assert!(msg.contains("关口电表"), "{msg}"),
        other => panic!("应拒绝: {other:?}"),
    }
}
