//! P2：准入、保护、执行器、手动模式、启停与退出行为。
//!
//! 控制器是纯状态机，时间由测试传入；运行时测试走真实的 `CommandService` 与 DataCenter。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_control::command::{WritePoint, check_permission, check_value};
use collector_control::config::ControlConfig;
use collector_control::controller::{Controller, Dispatch, DispatchResult, pf_to_q, split};
use collector_control::input::Sampler;
use collector_control::model::{
    Authority, CmdStatus, ControlMode, RunState, StationState, cmd_error, protect_code,
};
use collector_core::center::DataCenter;
use collector_core::command::{AdmissionPolicy, Command, CommandError, CommandService, Origin};
use collector_core::core::point::{DataPoint, DownDataPoint, PointMeta, PointRef, Val};
use serde_json::{Value, json};

fn unit_json(id: &str, device: &str) -> Value {
    json!({
        "id": id, "kind": "pcs", "device": device,
        "capabilities": {"p_ctrl": true, "q_ctrl": true, "charge": true,
                         "discharge": true, "start_stop": true},
        "points": {
            "p_actual": "p", "q_actual": "q", "p_set": {"key": "pset", "scale": 0.1},
            "q_set": "qset", "fault": "fault", "p_max_dis": "pmd", "p_max_chg": "pmc",
            "soc": "soc", "run_state": "run", "run_cmd": "start", "stop_cmd": "stop",
            "reset_cmd": "reset"
        },
        "p_rated_kw": 100.0, "s_rated_kva": 100.0, "sign_confirmed": true
    })
}

fn config_with(units: Vec<Value>, extra: Value) -> ControlConfig {
    let mut j = json!({
        "version": 1, "sample_interval_ms": 50, "stale_after_ms": 1000,
        "confirm_timeout_ms": 1000, "run_timeout_ms": 2000,
        "safe_zero_timeout_ms": 5000, "remote_setpoint_timeout_ms": 3000,
        "units": units
    });
    for (k, v) in extra.as_object().unwrap() {
        j[k] = v.clone();
    }
    serde_json::from_value(j).unwrap()
}

fn config(n: usize) -> ControlConfig {
    let units = (1..=n)
        .map(|i| unit_json(&format!("u{i}"), &format!("d{i}")))
        .collect();
    config_with(units, json!({}))
}

/// 设备模拟：每个设备一组点位，值可修改；pset 下发后可模拟 PCS 跟随。
struct Sim {
    center: DataCenter,
    ids: HashMap<(String, String), u32>,
}

impl Sim {
    fn new() -> Self {
        Self {
            center: DataCenter::new(8),
            ids: HashMap::new(),
        }
    }

    fn set(&mut self, dev: &str, values: &[(&str, f64)]) {
        let pts = values
            .iter()
            .map(|(k, v)| {
                let n = self.ids.len() as u32 + 1;
                let id = *self.ids.entry((dev.into(), k.to_string())).or_insert(n);
                DataPoint::new(id, Val::F64(*v), PointMeta::new(*k, *k).into_shared())
            })
            .collect();
        self.center.ingest(dev, pts);
    }

    /// 一台运行中、无故障、SOC 50% 的单元。p/q 为设备读数（内部值 = 读数，scale 1）。
    fn unit(&mut self, dev: &str, p: f64, running: bool) {
        self.set(
            dev,
            &[
                ("p", p),
                ("q", 0.0),
                ("fault", 0.0),
                ("pmd", 100.0),
                ("pmc", 100.0),
                ("soc", 50.0),
                ("run", running as u8 as f64),
            ],
        );
    }
}

struct Rig {
    sim: Sim,
    sampler: Sampler,
    ctl: Controller,
    t0: Instant,
    cmd: u32,
}

impl Rig {
    fn new(cfg: ControlConfig) -> Self {
        let cfg = Arc::new(cfg);
        let mut ctl = Controller::new(Arc::clone(&cfg));
        ctl.set_ready(true);
        Self {
            sim: Sim::new(),
            sampler: Sampler::new(Arc::clone(&cfg)),
            ctl,
            t0: Instant::now(),
            cmd: 0,
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.t0 + Duration::from_millis(ms)
    }

    /// 走一个周期。采样时间用真实时间（采样器只用它判断过期），控制器用虚拟时间。
    fn step(&mut self, ms: u64) -> (StationState, Vec<(usize, Dispatch)>) {
        let mut st = self.sampler.sample(&self.sim.center, Instant::now());
        let out = self.ctl.step(&mut st, self.at(ms));
        (st, out)
    }

    fn write(&mut self, point: WritePoint, value: f64, ms: u64) {
        self.cmd += 1;
        self.ctl.apply_write(
            self.cmd,
            collector_control::command::Write { point, value },
            self.at(ms),
        );
    }
}

/// 从下发动作中取出 (设备, key) → 值。
fn sent(out: &[(usize, Dispatch)]) -> HashMap<(String, String), f64> {
    let mut m = HashMap::new();
    for (_, d) in out {
        for p in &d.points {
            let PointRef::Key(k) = &p.point else { panic!() };
            m.insert((d.device.clone(), k.clone()), p.value.as_f64().unwrap());
        }
    }
    m
}

fn get(m: &HashMap<(String, String), f64>, dev: &str, key: &str) -> Option<f64> {
    m.get(&(dev.to_string(), key.to_string())).copied()
}

// ---------------------------------------------------------------- 分配

#[test]
fn split_is_proportional_and_reports_unallocated_instead_of_truncating() {
    let ranges = [(-50.0, 100.0), (-50.0, 50.0), (-10.0, 10.0)];
    let a = split(120.0, &[0, 1], &ranges);
    assert_eq!(a.alloc, vec![80.0, 40.0, 0.0]);
    assert_eq!(a.unallocated, 0.0);

    let a = split(200.0, &[0, 1], &ranges);
    assert_eq!(a.alloc, vec![100.0, 50.0, 0.0]);
    assert_eq!(a.unallocated, 50.0, "超出能力的部分必须报告");

    let a = split(-60.0, &[0, 1], &ranges);
    assert_eq!(a.alloc, vec![-30.0, -30.0, 0.0]);

    let a = split(10.0, &[], &ranges);
    assert_eq!((a.alloc, a.unallocated), (vec![0.0; 3], 10.0));
}

#[test]
fn power_factor_converts_to_reactive_power_with_sign() {
    assert!((pf_to_q(100.0, 0.8) - 75.0).abs() < 1e-9);
    assert!(
        (pf_to_q(-100.0, 0.8) - 75.0).abs() < 1e-9,
        "Q 与 P 方向无关"
    );
    assert!((pf_to_q(100.0, -0.8) + 75.0).abs() < 1e-9, "容性为负");
    assert_eq!(pf_to_q(100.0, 1.0), 0.0);
}

// ---------------------------------------------------------------- 手动模式与执行器

#[test]
fn manual_setpoint_is_split_scaled_and_confirmed_by_readback() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 0.0, true);
    rig.sim.unit("d2", 0.0, true);
    rig.step(0);

    rig.write(WritePoint::PSet, 120.0, 10);
    let (st, out) = rig.step(10);
    let m = sent(&out);
    // pset 映射 scale 0.1：内部 60 kW → 设备值 600。
    assert_eq!(get(&m, "d1", "pset"), Some(600.0));
    assert_eq!(get(&m, "d2", "pset"), Some(600.0));
    assert_eq!(st.control.target_p, Some(120.0));
    assert_eq!(st.units[0].p_alloc, Some(60.0));
    assert_eq!(st.control.cmd_last_status, CmdStatus::Executing);

    // 设备跟随后，命令确认。
    rig.sim.unit("d1", 60.0, true);
    rig.sim.unit("d2", 60.0, true);
    let (st, _) = rig.step(200);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Confirmed);
    assert_eq!(st.control.cmd_last_point, 4005);
}

#[test]
fn readback_mismatch_reports_unknown_and_does_not_resend_new_values() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 50.0, 0);
    let (_, out) = rig.step(0);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(500.0));
    // 设备一直不跟随。
    let (st, out) = rig.step(400);
    assert!(out.is_empty(), "未到重写间隔前不重复下发");
    assert_eq!(st.control.cmd_last_status, CmdStatus::Executing);
    let (st, _) = rig.step(1100);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Unknown);
    assert_eq!(st.control.cmd_last_error, cmd_error::CONFIRM_TIMEOUT);
}

#[test]
fn unchanged_setpoints_are_rewritten_periodically_as_liveness_signal() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    let (_, out) = rig.step(0);
    assert_eq!(
        get(&sent(&out), "d1", "pset"),
        Some(0.0),
        "首个周期写一次当前设定"
    );
    let (_, out) = rig.step(100);
    assert!(out.is_empty());
    // 重写间隔 = 确认超时的一半 = 500ms
    let (_, out) = rig.step(600);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));
}

#[test]
fn deadband_and_regulation_period_limit_normal_changes_but_not_new_setpoints() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PowerDeadband, 5.0, 0);
    rig.write(WritePoint::PowerPeriod, 1000.0, 0);
    rig.write(WritePoint::PSet, 50.0, 0);
    let (_, out) = rig.step(0);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(500.0));
    // 新给定立即生效，即使在调节周期内。
    rig.write(WritePoint::PSet, 52.0, 100);
    let (_, out) = rig.step(100);
    assert!(
        get(&sent(&out), "d1", "pset").is_none(),
        "变化 2 kW 小于死区 5 kW，不下发"
    );
    rig.write(WritePoint::PSet, 80.0, 200);
    let (_, out) = rig.step(200);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(800.0));
}

#[test]
fn reactive_power_respects_apparent_power_after_active_power() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 80.0, 0);
    rig.write(WritePoint::QSet, 90.0, 0);
    let (st, out) = rig.step(0);
    let m = sent(&out);
    assert_eq!(get(&m, "d1", "pset"), Some(800.0));
    // S = 100，P = 80 → Q 最多 60
    assert!((get(&m, "d1", "qset").unwrap() - 60.0).abs() < 1e-9);
    assert!((st.control.target_q_unallocated.unwrap() - 30.0).abs() < 1e-9);
}

#[test]
fn power_factor_mode_derives_reactive_target_from_active_target() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::QMode, 1.0, 0);
    rig.write(WritePoint::PSet, 60.0, 0);
    rig.write(WritePoint::PfSet, 0.8, 0);
    let (st, _) = rig.step(0);
    assert!((st.control.target_q.unwrap() - 45.0).abs() < 1e-9);
}

#[test]
fn units_without_capacity_get_zero_and_rest_take_over() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 0.0, true);
    rig.sim.unit("d2", 0.0, true);
    rig.sim.set("d2", &[("soc", 5.0)]); // 低于 SOC 下限 10%，禁止放电
    rig.step(0);
    rig.write(WritePoint::PSet, 150.0, 0);
    let (st, out) = rig.step(0);
    let m = sent(&out);
    assert_eq!(get(&m, "d1", "pset"), Some(1000.0));
    assert_eq!(get(&m, "d2", "pset"), None, "d2 已经是 0，不重复下发");
    assert_eq!(st.units[1].p_alloc, Some(0.0));
    assert_eq!(st.control.target_p_unallocated, Some(50.0));
}

// ---------------------------------------------------------------- 保护

#[test]
fn faulted_unit_is_zeroed_latched_and_recovers_only_after_reset() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 0.0, true);
    rig.sim.unit("d2", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 100.0, 0);
    let (_, out) = rig.step(0);
    assert_eq!(get(&sent(&out), "d2", "pset"), Some(500.0));

    rig.sim.set("d2", &[("fault", 1.0)]);
    let (st, out) = rig.step(100);
    let m = sent(&out);
    assert_eq!(get(&m, "d2", "pset"), Some(0.0), "故障单元立即清零");
    assert_eq!(get(&m, "d1", "pset"), Some(1000.0), "其余单元接管");
    assert_ne!(st.control.protect_code & protect_code::UNIT_FAULT, 0);
    assert!(!st.control.protect_latched, "单台故障不锁全站");

    // 故障消失，但仍锁存。
    rig.sim.set("d2", &[("fault", 0.0)]);
    let (st, _) = rig.step(200);
    assert_eq!(st.units[1].p_alloc, Some(0.0));
    // 复归后重新参与，并向单元下发复位。
    rig.write(WritePoint::FaultReset, 1.0, 300);
    let (st, out) = rig.step(300);
    assert_eq!(st.control.protect_code & protect_code::UNIT_FAULT, 0);
    assert_eq!(st.units[1].p_alloc, Some(50.0));
    assert!(
        get(&sent(&out), "d2", "reset").is_none(),
        "已无故障的单元不发复位"
    );
}

#[test]
fn reset_command_is_sent_to_units_still_faulted() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.sim.set("d1", &[("fault", 1.0)]);
    let (st, _) = rig.step(0);
    assert!(st.control.protect_latched, "全部单元故障时站级锁存");
    rig.write(WritePoint::FaultReset, 1.0, 100);
    let (_, out) = rig.step(100);
    assert_eq!(get(&sent(&out), "d1", "reset"), Some(1.0));
}

#[test]
fn estop_latches_stops_every_unit_and_survives_until_reset() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 30.0, true);
    rig.sim.unit("d2", 30.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 60.0, 0);
    rig.step(0);

    rig.write(WritePoint::EStop, 1.0, 100);
    let (st, out) = rig.step(100);
    let m = sent(&out);
    assert_eq!(get(&m, "d1", "stop"), Some(1.0));
    assert_eq!(get(&m, "d2", "stop"), Some(1.0));
    assert_eq!(get(&m, "d1", "pset"), Some(0.0), "急停不受死区和周期限制");
    assert!(st.control.estop_active && st.control.protect_latched);

    rig.sim.set("d1", &[("run", 0.0), ("p", 0.0)]);
    rig.sim.set("d2", &[("run", 0.0), ("p", 0.0)]);
    let (st, _) = rig.step(200);
    assert_eq!(st.control.run_state, RunState::Stopped);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Confirmed);
    assert!(st.control.estop_active, "急停锁存直到故障复归");

    rig.write(WritePoint::FaultReset, 1.0, 300);
    let (st, _) = rig.step(300);
    assert!(!st.control.estop_active && !st.control.protect_latched);
}

#[test]
fn stale_grid_meter_triggers_safe_zero_then_stop_after_timeout() {
    let mut cfg = config(1);
    cfg.grid = Some(
        serde_json::from_value(json!({"device": "meter", "p": "gp", "sign_confirmed": true}))
            .unwrap(),
    );
    let mut rig = Rig::new(cfg);
    rig.sim.unit("d1", 50.0, true);
    rig.sim.set("meter", &[("gp", 0.0)]);
    rig.step(0);
    rig.write(WritePoint::PSet, 50.0, 0);
    rig.step(0);

    // 电表通讯中断
    rig.sim
        .center
        .ingest("meter", vec![DataPoint::comm_status(true)]);
    let (st, out) = rig.step(100);
    assert!(st.control.safe_zero_active);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));
    assert_eq!(st.control.safe_zero_remaining_s, 5);
    assert!(get(&sent(&out), "d1", "stop").is_none(), "超时前不停机");

    let (st, out) = rig.step(5200);
    assert_eq!(
        get(&sent(&out), "d1", "stop"),
        Some(1.0),
        "安全清零超时后停机"
    );
    assert_eq!(st.control.run_state, RunState::Stopping);

    // 恢复后不自动重启，也不恢复功率：需要重新下发启动。
    rig.sim
        .center
        .ingest("meter", vec![DataPoint::comm_status(false)]);
    rig.sim.set("meter", &[("gp", 0.0)]);
    rig.sim.set("d1", &[("run", 0.0), ("p", 0.0)]);
    let (st, _) = rig.step(5300);
    assert!(!st.control.safe_zero_active);
    assert_eq!(st.control.run_state, RunState::Stopped);
    assert_eq!(st.units[0].p_alloc, Some(0.0));
}

#[test]
fn remote_setpoint_expires_and_falls_back_to_zero() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::AgcEnable, 1.0, 0);
    rig.write(WritePoint::Authority, 1.0, 0);
    rig.write(WritePoint::PSet, 40.0, 0);
    let (st, out) = rig.step(0);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(400.0));
    assert!(!st.control.safe_zero_active);

    let (st, out) = rig.step(3100);
    assert_ne!(st.control.protect_code & protect_code::REMOTE_TIMEOUT, 0);
    assert_eq!(st.control.p_set, 0.0, "远程给定失效后回退为 0");
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));

    // 主站重新下发后恢复。
    rig.write(WritePoint::PSet, 30.0, 3200);
    let (st, out) = rig.step(3200);
    assert!(!st.control.safe_zero_active);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(300.0));
}

#[test]
fn switching_authority_clears_previous_holders_setpoints() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 40.0, 0);
    rig.step(0);
    rig.write(WritePoint::Authority, 1.0, 100);
    let (st, out) = rig.step(100);
    assert_eq!(st.control.authority, Authority::Remote);
    assert_eq!(st.control.p_set, 0.0);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));
}

#[test]
fn auto_mode_and_non_constant_power_hold_zero() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 40.0, 0);
    rig.write(WritePoint::Mode, 1.0, 0);
    let (st, _) = rig.step(0);
    assert_eq!(st.control.mode, ControlMode::Auto);
    assert_eq!(
        st.control.target_p,
        Some(0.0),
        "自动策略在 P5 实现前目标为 0"
    );
    rig.write(WritePoint::Mode, 0.0, 100);
    rig.write(WritePoint::RunMode, 0.0, 100);
    let (st, _) = rig.step(100);
    assert_eq!(st.control.target_p, Some(0.0));
}

// ---------------------------------------------------------------- 启停

#[test]
fn start_and_stop_flow_confirm_by_run_state_feedback() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 0.0, false);
    rig.sim.unit("d2", 0.0, false);
    let (st, _) = rig.step(0);
    assert_eq!(st.control.run_state, RunState::Stopped);
    assert_eq!(st.units[0].p_alloc, Some(0.0), "停机单元不分配功率");

    rig.write(WritePoint::RunCmd, 1.0, 0);
    let (st, out) = rig.step(0);
    let m = sent(&out);
    assert_eq!(
        (get(&m, "d1", "start"), get(&m, "d2", "start")),
        (Some(1.0), Some(1.0))
    );
    assert_eq!(st.control.run_state, RunState::Starting);
    let (_, out) = rig.step(100);
    assert!(
        get(&sent(&out), "d1", "start").is_none(),
        "脉冲命令不在每个周期重发"
    );

    rig.sim.set("d1", &[("run", 1.0)]);
    let (st, _) = rig.step(200);
    assert_eq!(st.control.run_state, RunState::Starting, "等待全部单元");
    rig.sim.set("d2", &[("run", 1.0)]);
    let (st, _) = rig.step(300);
    assert_eq!(st.control.run_state, RunState::Running);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Confirmed);

    rig.write(WritePoint::RunCmd, 0.0, 400);
    let (_, out) = rig.step(400);
    assert_eq!(get(&sent(&out), "d1", "stop"), Some(1.0));
    // 一台停不下来：超时后部分成功。
    rig.sim.set("d1", &[("run", 0.0)]);
    let (st, _) = rig.step(2500);
    assert_eq!(st.control.cmd_last_status, CmdStatus::PartialSuccess);
    assert_eq!(st.control.cmd_last_error, cmd_error::EXEC_TIMEOUT);
}

#[test]
fn dispatch_failure_is_counted_and_fails_the_pending_command() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 0.0, true);
    rig.step(0);
    rig.write(WritePoint::PSet, 50.0, 0);
    rig.step(0);
    rig.ctl.on_dispatch(0, DispatchResult::Failed);
    let (st, out) = rig.step(100);
    assert_eq!(st.control.cmd_dropped, 1);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Failed);
    assert_eq!(st.control.cmd_last_error, cmd_error::DISPATCH_FAILED);
    assert_eq!(
        get(&sent(&out), "d1", "pset"),
        Some(500.0),
        "下次周期重新下发"
    );
}

#[test]
fn shutdown_zeroes_then_optionally_stops() {
    let mut rig = Rig::new(config(1));
    rig.sim.unit("d1", 30.0, true);
    let (st, _) = rig.step(0);
    let m = sent(&rig.ctl.shutdown_actions(&st, false));
    assert_eq!(get(&m, "d1", "pset"), Some(0.0));
    assert_eq!(get(&m, "d1", "qset"), Some(0.0));
    assert!(get(&m, "d1", "stop").is_none());
    let m = sent(&rig.ctl.shutdown_actions(&st, true));
    assert_eq!(get(&m, "d1", "stop"), Some(1.0));
}

// ---------------------------------------------------------------- 准入

fn station_with(f: impl FnOnce(&mut StationState)) -> StationState {
    let cfg = Arc::new(config(2));
    let sim = Sim::new();
    let mut st = Sampler::new(cfg).sample(&sim.center, Instant::now());
    st.control.ready = true;
    f(&mut st);
    st
}

#[test]
fn permission_matrix() {
    use Origin::*;
    use WritePoint as W;
    let local = station_with(|_| {});
    let remote = station_with(|s| s.control.authority = Authority::Remote);
    let remote_agc = station_with(|s| {
        s.control.authority = Authority::Remote;
        s.control.agc_enable = true;
    });
    let latched = station_with(|s| s.control.protect_latched = true);
    let auto = station_with(|s| s.control.mode = ControlMode::Auto);

    let ok = |p, o, s: &StationState| check_permission(p, o, s).is_ok();
    // 控制权只能本地切换
    assert!(ok(W::Authority, Api, &remote));
    assert!(!ok(W::Authority, Iec104, &local));
    // 持权方
    assert!(ok(W::PSet, Api, &local));
    assert!(!ok(W::PSet, Modbus, &local));
    assert!(!ok(W::PSet, Api, &remote), "远程控制权下本地不能写有功给定");
    assert!(!ok(W::PSet, Iec104, &remote), "AGC 未投入");
    assert!(ok(W::PSet, Iec104, &remote_agc));
    assert!(!ok(W::PSet, Api, &auto), "自动模式拒绝有功给定");
    assert!(ok(W::QSet, Api, &auto), "无功给定不受控制模式影响");
    // 本地限定
    for p in [W::AntirefluxEnable, W::SocMin, W::DcChgVLimit, W::Mode] {
        assert!(!ok(p, Iec104, &remote_agc), "{p:?} 只允许本地");
        assert!(ok(p, Api, &remote_agc), "{p:?} 本地在远程控制权下仍可改");
    }
    // 急停任何时候都允许
    assert!(ok(W::EStop, Iec104, &local));
    assert!(ok(W::EStop, Api, &latched));
    // 锁存中只允许复位
    assert!(!ok(W::PSet, Api, &latched));
    assert!(ok(W::FaultReset, Api, &latched));
    // 脚本无权
    assert!(!ok(W::EStop, Script, &local));
}

#[test]
fn value_checks_reject_instead_of_clamping() {
    let st = station_with(|_| {});
    let bad = |p, v| check_value(p, v, &st).is_err();
    assert!(bad(WritePoint::PSet, 201.0), "超出 ±Σ额定 200");
    assert!(!bad(WritePoint::PSet, -200.0));
    assert!(bad(WritePoint::PSet, f64::NAN));
    assert!(bad(WritePoint::PfSet, 0.3));
    assert!(!bad(WritePoint::PfSet, -0.9));
    assert!(bad(WritePoint::Authority, 2.0));
    assert!(bad(WritePoint::Authority, 0.5));
    assert!(bad(WritePoint::SocMin, 95.0), "SOC 下限不能高于上限");
    assert!(bad(WritePoint::RunMode, 5.0), "VSG 尚未支持");
    assert!(!bad(WritePoint::RunMode, 3.0));
    assert!(bad(WritePoint::FaultReset, 0.0));
}

#[test]
fn write_points_have_unique_ids_keys_and_readbacks() {
    let mut ids = HashSet::new();
    let mut keys = HashSet::new();
    for p in WritePoint::ALL {
        assert!(ids.insert(p.id()), "{p:?}");
        assert!(keys.insert(p.key()), "{p:?}");
        assert_eq!(WritePoint::from_id(p.id()), Some(p));
        assert_eq!(WritePoint::from_key(p.key()), Some(p));
        if let Some(rb) = p.readback_id() {
            assert_eq!(rb, p.id() + 2000);
        }
    }
}

// ---------------------------------------------------------------- 端到端

fn leak(center: DataCenter) -> &'static DataCenter {
    Box::leak(Box::new(center))
}

#[tokio::test]
async fn end_to_end_write_through_command_service_reaches_device() {
    let center = leak(DataCenter::new(4));
    // 设备下行通道：收集 EMU 下发的点。
    let (dev_tx, mut dev_rx) = tokio::sync::mpsc::channel::<Vec<DownDataPoint>>(16);
    center.attach_downlink("d1", dev_tx).unwrap();
    let put = |p: f64| {
        let pts = [
            ("p", p),
            ("q", 0.0),
            ("fault", 0.0),
            ("pmd", 100.0),
            ("pmc", 100.0),
            ("soc", 50.0),
            ("run", 1.0),
        ]
        .iter()
        .enumerate()
        .map(|(i, (k, v))| {
            DataPoint::new(
                i as u32 + 1,
                Val::F64(*v),
                PointMeta::new(*k, *k).into_shared(),
            )
        })
        .collect();
        center.ingest("d1", pts);
    };
    put(0.0);

    let token = tokio_util::sync::CancellationToken::new();
    let devices: HashSet<String> = ["d1".to_string()].into();
    let (handle, task) =
        collector_control::start(config(1), &devices, center, token.clone()).unwrap();
    let commands = CommandService::default();
    commands.install(handle.admission());
    let join = tokio::spawn(task);

    // 脚本无权写 emu
    let denied = commands.submit_one(
        center,
        Origin::Script,
        "emu".into(),
        DownDataPoint::by_id(4005, Val::F64(10.0)),
    );
    assert!(matches!(denied, Err(CommandError::Rejected(_))));
    // 超出范围在入口即拒绝
    let invalid = commands.submit_one(
        center,
        Origin::Api,
        "emu".into(),
        DownDataPoint::by_key("grid.p_set".into(), Val::F64(1e6)),
    );
    assert!(matches!(
        invalid,
        Err(CommandError::Rejected(_)) | Err(CommandError::Invalid(_))
    ));
    // 尚未实现的功能在入口拒绝，不会出现“已接受却无人执行”
    let unsupported = commands.submit_one(
        center,
        Origin::Api,
        "emu".into(),
        DownDataPoint::by_id(5005, Val::U8(1)),
    );
    assert!(unsupported.is_err());

    commands
        .submit_one(
            center,
            Origin::Api,
            "emu".into(),
            DownDataPoint::by_id(4005, Val::F64(40.0)),
        )
        .unwrap();

    // 设备收到 pset = 40 / 0.1 = 400。
    let deadline = Instant::now() + Duration::from_secs(3);
    let got = loop {
        let batch = tokio::time::timeout(Duration::from_secs(3), dev_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Some(p) = batch
            .iter()
            .find(|p| p.point == PointRef::Key("pset".into()) && p.value.as_f64().unwrap() != 0.0)
        {
            break p.value.as_f64().unwrap();
        }
        assert!(Instant::now() < deadline);
    };
    assert_eq!(got, 400.0);
    assert_eq!(
        center.read_by_key("emu", "rb.grid.p_set").unwrap().value,
        Val::F64(40.0)
    );
    assert_eq!(
        center.read_by_key("emu", "cmd.last_status").unwrap().value,
        Val::U8(1)
    );

    // 设备跟随后，命令确认。
    put(40.0);
    let deadline = Instant::now() + Duration::from_secs(3);
    while center.read_by_key("emu", "cmd.last_status").unwrap().value != Val::U8(2) {
        assert!(Instant::now() < deadline, "命令没有被确认");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let hb1 = center
        .read_by_key("emu", "heartbeat")
        .unwrap()
        .value
        .as_f64()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    let hb2 = center
        .read_by_key("emu", "heartbeat")
        .unwrap()
        .value
        .as_f64()
        .unwrap();
    assert!(hb2 > hb1, "心跳持续增加");

    // 优雅退出：清零并下发停机（默认 exit_action = stop）。
    while dev_rx.try_recv().is_ok() {}
    token.cancel();
    // 设备在清零后跟随，退出流程才会继续停机。
    let mut zeroed = false;
    let mut stopped = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(zeroed && stopped) {
        assert!(Instant::now() < deadline, "退出时没有清零并停机");
        if let Ok(Some(batch)) =
            tokio::time::timeout(Duration::from_millis(100), dev_rx.recv()).await
        {
            for p in batch {
                match &p.point {
                    PointRef::Key(k) if k == "pset" && p.value.as_f64().unwrap() == 0.0 => {
                        zeroed = true;
                        put(0.0);
                    }
                    PointRef::Key(k) if k == "stop" => stopped = true,
                    _ => {}
                }
            }
        }
    }
    join.await.unwrap();
    assert!(!center.has_downlink("emu"));
    // 停止后写入被拒绝（无下行通道）。
    assert!(
        commands
            .submit_one(
                center,
                Origin::Api,
                "emu".into(),
                DownDataPoint::by_id(4005, Val::F64(1.0))
            )
            .is_err()
    );
}

#[tokio::test]
async fn admission_rejects_while_not_ready() {
    let st = station_with(|s| s.control.ready = false);
    let (_tx, rx) = tokio::sync::watch::channel(Arc::new(st));
    let policy = collector_control::command::EmuAdmission::new(rx);
    let cmd = Command {
        device: "emu".into(),
        point: DownDataPoint::by_id(4005, Val::F64(1.0)),
    };
    assert!(matches!(
        policy.check(Origin::Api, &cmd),
        Err(CommandError::Unavailable(_))
    ));
    // 其他设备不受 emu 准入影响
    let other = Command {
        device: "pcs1".into(),
        point: DownDataPoint::by_id(1, Val::F64(1.0)),
    };
    assert!(policy.check(Origin::Iec104, &other).is_ok());
}

#[test]
fn state_check_before_execution_blocks_writes_queued_behind_an_estop() {
    use collector_control::command::check_state;
    let latched = station_with(|s| {
        s.control.estop_active = true;
        s.control.protect_latched = true;
    });
    assert!(check_state(WritePoint::PSet, &latched).is_err());
    assert!(check_state(WritePoint::RunCmd, &latched).is_err());
    assert!(check_state(WritePoint::FaultReset, &latched).is_ok());
    let auto = station_with(|s| s.control.mode = ControlMode::Auto);
    assert!(check_state(WritePoint::PSet, &auto).is_err());
}

#[test]
fn shipped_example_config_is_valid_with_p2_fields() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/control/示例.json");
    let cfg = ControlConfig::load(path).unwrap();
    let devices: HashSet<String> = ["meter".to_string(), "pcs1".to_string()].into();
    cfg.validate(&devices).unwrap();
    assert_eq!(cfg.confirm_timeout_ms, 3000, "默认值");
    assert_eq!(cfg.exit_action, collector_control::config::ExitAction::Stop);
}

#[test]
fn regulation_period_is_in_milliseconds_and_ramp_defaults_to_rated_sum() {
    let mut rig = Rig::new(config(2));
    rig.sim.unit("d1", 0.0, true);
    rig.sim.unit("d2", 0.0, true);
    let (st, _) = rig.step(0);
    assert_eq!(st.control.power_period, 1000.0, "初值 1000 ms");
    assert_eq!(st.control.power_ramp, 200.0, "初值为额定功率之和 kW/s");

    rig.write(WritePoint::PowerPeriod, 300.0, 0);
    rig.write(WritePoint::PSet, 100.0, 0);
    rig.step(0);
    // 同一给定下 SOC 变化导致的常规重分配，受 300 ms 周期限制
    rig.sim.set("d2", &[("pmd", 50.0)]);
    let (_, out) = rig.step(200);
    assert!(
        get(&sent(&out), "d1", "pset").is_none(),
        "200 ms < 300 ms 周期"
    );
    let (_, out) = rig.step(350);
    assert!(
        get(&sent(&out), "d1", "pset").is_some(),
        "超过 300 ms 后重新分配"
    );
}
