//! P6：事件记录、并离网切换、自动待机、EMU 重启。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use collector_control::command::WritePoint;
use collector_control::config::ControlConfig;
use collector_control::events::{EventKind, Level, diff};
use collector_control::model::{CmdStatus, GridSwitchState, RunState, cmd_error};
use collector_control::store::EventQuery;
use collector_core::center::DataCenter;
use collector_core::command::{CommandService, Origin};
use collector_core::core::point::{DataPoint, DownDataPoint, PointMeta, PointRef, Val};
use serde_json::{Value, json};

mod common;
use common::*;

/// 带并离网与待机点位的单元。
fn full_unit(id: &str, device: &str) -> Value {
    let mut u = unit_json(id, device);
    u["points"]["grid_mode"] = json!({"key": "gm", "on_grid": 0, "off_grid": 1});
    u["points"]["grid_mode_cmd"] = json!({"key": "gmc", "on_grid": 0, "off_grid": 1});
    u["points"]["standby_cmd"] = json!("standby");
    u
}

fn full_rig(n: usize, extra: Value) -> Rig {
    let units = (1..=n)
        .map(|i| full_unit(&format!("u{i}"), &format!("d{i}")))
        .collect();
    let mut cfg = config_with(units, extra);
    cfg.standby_hold_ms = 1000;
    let mut r = Rig::new(cfg);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    for i in 1..=n {
        let d = format!("d{i}");
        r.sim.unit(&d, 0.0, true);
        r.sim.set(&d, &[("gm", 0.0)]);
    }
    r
}

// ---------------------------------------------------------------- 事件推导

#[test]
fn diff_reports_mode_protection_run_and_unit_changes() {
    let mut r = full_rig(2, json!({}));
    let (a, _) = r.step(0);
    r.write(WritePoint::Mode, 1.0, 0);
    r.write(WritePoint::EStop, 1.0, 0);
    r.sim.set("d2", &[("fault", 1.0)]);
    let (b, _) = r.step(100);
    let events = diff(&a, &b);
    let has = |k: EventKind, l: Level, text: &str| {
        events
            .iter()
            .any(|e| e.kind == k && e.level == l && e.message.contains(text))
    };
    assert!(
        has(EventKind::Mode, Level::Info, "控制模式 手动 → 自动"),
        "{events:?}"
    );
    assert!(has(EventKind::Protect, Level::Alarm, "急停"));
    assert!(has(EventKind::Unit, Level::Alarm, "单元 u2 在线 → 故障"));
    assert!(has(EventKind::Run, Level::Info, "站运行状态"));
    assert!(diff(&b, &b).is_empty(), "状态不变不产生事件");
}

#[test]
fn diff_reports_final_result_of_long_commands_once() {
    let mut r = full_rig(1, json!({}));
    r.step(0);
    r.write(WritePoint::PSet, 50.0, 0);
    let (a, _) = r.step(0);
    assert_eq!(a.control.cmd_last_status, CmdStatus::Executing);
    r.sim.unit("d1", 50.0, true);
    r.sim.set("d1", &[("gm", 0.0)]);
    let (b, _) = r.step(100);
    let events = diff(&a, &b);
    assert!(
        events
            .iter()
            .any(|e| e.kind == EventKind::Command && e.message.contains("已确认")),
        "{events:?}"
    );
    let (c, _) = r.step(200);
    assert!(
        !diff(&b, &c).iter().any(|e| e.kind == EventKind::Command),
        "结果只报告一次"
    );
}

// ---------------------------------------------------------------- 并离网切换

#[test]
fn grid_switch_holds_power_then_confirms_by_feedback() {
    let mut r = full_rig(2, json!({"grid_switch_timeout_ms": 5000}));
    r.step(0);
    r.write(WritePoint::PSet, 80.0, 0);
    r.step(0);
    assert_eq!(r.ctl.state().off_grid, Some(false));

    r.write(WritePoint::GridModeCmd, 1.0, 100);
    r.write(WritePoint::PSet, 20.0, 100); // 切换中改给定：暂停分配，不生效
    let (st, out) = r.step(100);
    let m = sent(&out);
    assert_eq!(get(&m, "d1", "gmc"), Some(1.0));
    assert_eq!(get(&m, "d2", "gmc"), Some(1.0));
    assert!(
        get(&m, "d1", "pset").is_none(),
        "切换中保持原设定，不下发新值"
    );
    assert_eq!(st.control.grid_switch_state, GridSwitchState::Switching);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Executing);
    // 周期性重写仍保持原设定（400 = 40 kW / 0.1）
    let (_, out) = r.step(700);
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(400.0));

    r.sim.set("d1", &[("gm", 1.0)]);
    let (st, _) = r.step(800);
    assert_eq!(
        st.control.grid_switch_state,
        GridSwitchState::Switching,
        "等待全部单元"
    );
    assert!(st.control.grid_mode_mismatch);
    r.sim.set("d2", &[("gm", 1.0)]);
    let (st, out) = r.step(900);
    assert_eq!(st.control.grid_switch_state, GridSwitchState::Success);
    // 最近一条命令是切换中写入的有功给定（4005），不是切换命令本身。
    assert_eq!(st.control.cmd_last_point, 4005);
    assert_eq!(st.control.off_grid, Some(true));
    // 离网：功率目标清零
    assert_eq!(st.control.target_p, Some(0.0));
    assert_eq!(get(&sent(&out), "d1", "pset"), Some(0.0));
}

#[test]
fn grid_switch_times_out_and_blocks_conflicting_commands() {
    use collector_control::command::check_state;
    let mut r = full_rig(2, json!({"grid_switch_timeout_ms": 1000}));
    r.step(0);
    r.write(WritePoint::GridModeCmd, 1.0, 0);
    let (st, _) = r.step(0);
    for p in [
        WritePoint::RunCmd,
        WritePoint::Restart,
        WritePoint::GridModeCmd,
    ] {
        assert!(check_state(p, &st).is_err(), "{p:?}");
    }
    assert!(
        check_state(WritePoint::EStop, &st).is_ok(),
        "急停不受切换限制"
    );
    r.sim.set("d1", &[("gm", 1.0)]);
    let (st, _) = r.step(1100);
    assert_eq!(st.control.grid_switch_state, GridSwitchState::Failed);
    assert_eq!(st.control.cmd_last_status, CmdStatus::PartialSuccess);
    assert_eq!(st.control.cmd_last_error, cmd_error::EXEC_TIMEOUT);
    assert!(st.control.grid_mode_mismatch);
    assert_eq!(st.control.off_grid, Some(true), "一样多时按离网（偏保守）");
}

#[test]
fn grid_switch_without_feedback_reports_unknown() {
    let mut r = Rig::new(config(1)); // 没有并离网点位
    r.sim.unit("d1", 0.0, true);
    r.step(0);
    r.write(WritePoint::GridModeCmd, 1.0, 0);
    let (st, _) = r.step(0);
    assert_eq!(st.control.cmd_last_status, CmdStatus::Unknown);
    assert_eq!(st.control.grid_switch_state, GridSwitchState::Idle);
    assert_eq!(st.control.off_grid, None);
}

// ---------------------------------------------------------------- 自动待机

#[test]
fn idle_units_go_to_standby_after_hold_and_wake_on_demand() {
    let mut r = full_rig(3, json!({}));
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    // 目标 0：全部单元分配为 0
    let (_, out) = r.step(100);
    assert!(get(&sent(&out), "d1", "standby").is_none(), "未到保持时间");
    let (st, out) = r.step(1200);
    let m = sent(&out);
    let n = ["d1", "d2", "d3"]
        .iter()
        .filter(|d| get(&m, d, "standby").is_some())
        .count();
    assert_eq!(n, 3, "未投入调频/防逆流时可以全部待机");
    assert_eq!(st.control.standby_units, 3);
    // 待机的单元回报停机；站运行状态仍为运行（逻辑可用）
    for d in ["d1", "d2", "d3"] {
        r.sim.set(d, &[("run", 0.0)]);
    }
    let (st, _) = r.step(1300);
    assert_eq!(st.control.run_state, RunState::Running);

    // 需要 120 kW：120 / 0.8 = 150 → 唤醒两台（各 100）
    r.write(WritePoint::PSet, 120.0, 1400);
    let (st, out) = r.step(1400);
    let m = sent(&out);
    let woken = ["d1", "d2", "d3"]
        .iter()
        .filter(|d| get(&m, d, "start").is_some())
        .count();
    assert_eq!(woken, 2, "{m:?}");
    assert_eq!(
        st.control.target_p_unallocated,
        Some(120.0),
        "唤醒期间暂时分不出去"
    );
    // 两台运行后分配恢复，待机标记清除
    r.sim.set("d1", &[("run", 1.0)]);
    r.sim.set("d2", &[("run", 1.0)]);
    let (st, _) = r.step(1600);
    assert_eq!(st.control.target_p_unallocated, Some(0.0));
    assert_eq!(st.control.standby_units, 1);
}

#[test]
fn standby_keeps_one_unit_running_for_pfr_or_antireflux() {
    // 保留运行单元只在有关口电表时才有意义（调频、防逆流要靠它动作）。
    let units = (1..=2)
        .map(|i| full_unit(&format!("u{i}"), &format!("d{i}")))
        .collect();
    let mut cfg = config_with(units, json!({}));
    cfg.standby_hold_ms = 1000;
    cfg.grid = Some(
        serde_json::from_value(json!({"device": "meter", "p": "gp", "freq": "hz", "sign_confirmed": true}))
            .unwrap(),
    );
    let mut r = Rig::new(cfg);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    for d in ["d1", "d2"] {
        r.sim.unit(d, 0.0, true);
        r.sim.set(d, &[("gm", 0.0)]);
    }
    r.sim.set("meter", &[("gp", -50.0), ("hz", 50.0)]);
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    r.write(WritePoint::PfrEnable, 1.0, 0);
    r.step(100);
    r.sim.set("meter", &[("gp", -50.0), ("hz", 50.0)]);
    let (st, out) = r.step(1200);
    let m = sent(&out);
    let n = ["d1", "d2"]
        .iter()
        .filter(|d| get(&m, d, "standby").is_some())
        .count();
    assert_eq!(n, 1);
    assert_eq!(st.control.standby_units, 1);
}

#[test]
fn without_grid_meter_standby_does_not_keep_a_unit_for_pfr() {
    // 无电表时一次调频不会动作（且入口已拒绝投入）；即使旧数据里保存着投入状态，
    // 也不应为它保留运行单元。
    let mut r = full_rig(2, json!({}));
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    r.write(WritePoint::PfrEnable, 1.0, 0);
    r.step(100);
    let (st, _) = r.step(1200);
    assert_eq!(st.control.standby_units, 2);
}

#[test]
fn disabling_standby_wakes_units_and_manual_start_clears_flags() {
    let mut r = full_rig(1, json!({}));
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    r.step(100);
    r.step(1200);
    r.sim.set("d1", &[("run", 0.0)]);
    r.step(1300);
    r.write(WritePoint::StandbyEnable, 0.0, 1400);
    let (_, out) = r.step(1400);
    assert_eq!(
        get(&sent(&out), "d1", "start"),
        Some(1.0),
        "关闭待机使能时唤醒"
    );
}

#[test]
fn units_without_standby_point_never_standby() {
    let mut r = Rig::new(config(1));
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    r.step(100);
    let (st, _) = r.step(120_000);
    assert_eq!(st.control.standby_units, 0);
}

// ---------------------------------------------------------------- 事件存储

#[tokio::test]
async fn events_are_stored_paged_filtered_and_trimmed() {
    use collector_control::events::Draft;
    let store = memory_store().await;
    let mk = |i: usize, k, l| {
        (
            format!("2026-12-24 00:00:{i:02}.000"),
            Draft::new(k, l, format!("e{i}")),
        )
    };
    let batch: Vec<_> = (0..30)
        .map(|i| {
            let (k, l) = if i % 3 == 0 {
                (EventKind::Protect, Level::Alarm)
            } else {
                (EventKind::Mode, Level::Info)
            };
            mk(i, k, l)
        })
        .collect();
    store.append_events(&batch, 25).await.unwrap();
    let all = store
        .list_events(&EventQuery {
            limit: 100,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(all.len(), 25, "只保留最近 25 条");
    assert_eq!(all[0].message, "e29", "按时间倒序");
    let page = store
        .list_events(&EventQuery {
            limit: 10,
            before: Some(all[9].id),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(page[0].id, all[10].id, "分页接续");
    let alarms = store
        .list_events(&EventQuery {
            limit: 100,
            min_level: Some(Level::Warn),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(alarms.iter().all(|e| e.level == Level::Alarm));
    let modes = store
        .list_events(&EventQuery {
            limit: 100,
            kind: Some(EventKind::Mode),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(modes.iter().all(|e| e.kind == EventKind::Mode));
}

// ---------------------------------------------------------------- EMU 重启（端到端）

fn leak() -> &'static DataCenter {
    Box::leak(Box::new(DataCenter::new(4)))
}

fn put(center: &DataCenter, dev: &str, p: f64) {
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
    center.ingest(dev, pts);
}

async fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(std::time::Instant::now() < deadline, "等待超时: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emu_restart_reloads_config_without_stopping_and_rejects_invalid_config() {
    let center = leak();
    let (dev_tx, mut dev_rx) = tokio::sync::mpsc::channel::<Vec<DownDataPoint>>(256);
    center.attach_downlink("d1", dev_tx).unwrap();
    put(center, "d1", 0.0);
    let store = memory_store().await;

    // 可切换的“配置文件”
    let next: Arc<Mutex<Option<ControlConfig>>> = Arc::new(Mutex::new(None));
    let n2 = Arc::clone(&next);
    let reload: collector_control::Reload = Arc::new(move || {
        n2.lock()
            .unwrap()
            .clone()
            .ok_or_else(|| collector_control::ConfigError::Invalid(vec!["测试：无效配置".into()]))
    });
    let devices: HashSet<String> = ["d1".to_string()].into();
    let token = tokio_util::sync::CancellationToken::new();
    let (h, task) = collector_control::start(
        config(1),
        &devices,
        center,
        store.clone(),
        token.clone(),
        Some(reload),
    )
    .await
    .unwrap();
    let commands = CommandService::default();
    commands.install(h.admission());
    let join = tokio::spawn(task);
    let w = |id: u32, v: f64| DownDataPoint::by_id(id, Val::F64(v));

    // 1. 新配置无效：拒绝重启，原控制层继续运行
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(5004, 1.0))
        .unwrap();
    wait("重启被拒绝", || {
        let c = &h.state().control;
        c.cmd_last_point == 5004 && c.cmd_last_error == cmd_error::CONFIG_INVALID
    })
    .await;
    assert!(h.state().control.ready);
    assert_eq!(h.state().config_version, 1);

    // 2. 新配置有效：重启，版本更新，句柄与准入策略继续可用
    let mut cfg = config(1);
    cfg.version = 2;
    cfg.units[0].id = "renamed".into();
    *next.lock().unwrap() = Some(cfg);
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(4105, 20.0))
        .unwrap();
    wait("参数生效", || h.state().control.soc_min == 20.0).await;
    while dev_rx.try_recv().is_ok() {}
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(5004, 1.0))
        .unwrap();
    wait("重启完成", || {
        h.state().config_version == 2 && h.state().control.ready
    })
    .await;
    wait("重启目录更新", || {
        h.monitor_points()
            .iter()
            .any(|p| p.meta.key.as_ref() == "unit.renamed.p")
    })
    .await;
    assert!(
        !h.monitor_points()
            .iter()
            .any(|p| p.meta.key.as_ref() == "unit.u1.p")
    );
    let c = h.state().control.clone();
    assert_eq!(
        (c.cmd_last_point, c.cmd_last_status),
        (5004, CmdStatus::Confirmed)
    );
    assert_eq!(c.soc_min, 20.0, "参数跨重启保持");
    // 重启只清零，不停机
    let mut got_stop = false;
    while let Ok(batch) = dev_rx.try_recv() {
        got_stop |= batch
            .iter()
            .any(|p| p.point == PointRef::Key("stop".into()));
    }
    assert!(!got_stop, "EMU 重启不下发停机");
    // 重启后写入仍然可用
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(4105, 15.0))
        .unwrap();
    wait("重启后写入", || h.state().control.soc_min == 15.0).await;

    // 3. 事件记录
    wait("事件写库", || {
        let evs = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(h.events(&EventQuery {
                limit: 100,
                ..Default::default()
            }))
        })
        .unwrap();
        evs.iter().any(|e| e.message.contains("EMU 重启完成"))
            && evs.iter().any(|e| e.message.contains("EMU 重启被拒绝"))
    })
    .await;
    assert_eq!(h.dropped_events(), 0);

    token.cancel();
    join.await.unwrap();
}

#[test]
fn grid_switch_command_is_confirmed_when_it_is_the_last_command() {
    let mut r = full_rig(1, json!({}));
    r.step(0);
    r.write(WritePoint::GridModeCmd, 1.0, 0);
    r.step(0);
    r.sim.set("d1", &[("gm", 1.0)]);
    let (st, _) = r.step(100);
    assert_eq!(
        (st.control.cmd_last_point, st.control.cmd_last_status),
        (5005, CmdStatus::Confirmed)
    );
}

#[test]
fn standby_is_not_cancelled_while_the_unit_is_still_stopping() {
    let mut r = full_rig(1, json!({}));
    r.step(0);
    r.write(WritePoint::StandbyEnable, 1.0, 0);
    r.step(100);
    let (st, _) = r.step(1200);
    assert_eq!(st.control.standby_units, 1);
    // 设备还在运行（尚未停下）：宽限期内保持待机标记，也不重发
    let (st, out) = r.step(1400);
    assert_eq!(st.control.standby_units, 1);
    assert!(get(&sent(&out), "d1", "standby").is_none());
    // 宽限期（run_timeout 2000 ms）过后仍在运行：判定待机失败，清除标记
    let (st, _) = r.step(3400);
    assert_eq!(st.control.standby_units, 0);
}
