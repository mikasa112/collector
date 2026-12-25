//! P7：分级告警、BMS 数据与电池侧保护（单体电压/温度）。

use collector_control::command::WritePoint;
use collector_control::emu::EmuTable;
use collector_control::model::{Health, protect_code};
use serde_json::{Value, json};

mod common;
use common::*;

/// 两台单元：u1 带 BMS（经 PCS 转发）与分级告警，u2 普通。
fn cfg_with(bms: Value, alarms: Value, protect: Value) -> collector_control::config::ControlConfig {
    let mut u1 = unit_json("u1", "d1");
    u1["bms"] = bms;
    u1["points"]["alarms"] = alarms;
    config_with(
        vec![u1, unit_json("u2", "d2")],
        json!({ "protect": protect }),
    )
}

fn bms_points() -> Value {
    json!({"points": {
        "soc": "bsoc", "v_total": "bv", "chg_i_limit": "bci", "dis_i_limit": "bdi",
        "cell_v_max": "vmax", "cell_v_min": "vmin", "cell_t_max": "tmax", "cell_t_min": "tmin"
    }})
}

fn lfp() -> Value {
    json!({"cell_v_min": 2.8, "cell_v_max": 3.6, "cell_v_hysteresis": 0.05,
           "cell_t_max": 55.0, "cell_t_min_chg": 0.0})
}

/// u1 的 BMS 读数：电压 1000 V，充/放电流上限 80 A → 80 kW。
fn bms_ok(r: &mut Rig, vmin: f64, vmax: f64, tmax: f64) {
    r.sim.set(
        "d1",
        &[
            ("bsoc", 50.0),
            ("bv", 1000.0),
            ("bci", 80.0),
            ("bdi", 80.0),
            ("vmax", vmax),
            ("vmin", vmin),
            ("tmax", tmax),
            ("tmin", 20.0),
        ],
    );
}

fn rig(cfg: collector_control::config::ControlConfig) -> Rig {
    let mut r = Rig::new(cfg);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("d1", &[("a1", 0.0), ("a2", 0.0), ("a3", 0.0)]);
    r
}

fn alarms3() -> Value {
    json!([
        {"name": "风扇告警", "key": "a1", "level": 1},
        {"name": "绝缘降低", "key": "a2", "mask": 4, "level": 2, "block": "charge"},
        {"name": "直流过压", "key": "a3", "level": 3}
    ])
}

#[test]
fn config_validates_alarm_levels_and_protect_thresholds() {
    let devs = devices();
    cfg_with(bms_points(), alarms3(), lfp())
        .validate(&devs)
        .unwrap();

    for (alarm, why) in [
        (
            json!({"name": "x", "key": "k", "level": 1, "block": "charge"}),
            "1 级",
        ),
        (json!({"name": "x", "key": "k", "level": 2}), "2 级"),
        (
            json!({"name": "x", "key": "k", "level": 3, "block": "charge"}),
            "3 级",
        ),
        (json!({"name": "x", "key": "k", "level": 4}), "level"),
    ] {
        let err = cfg_with(Value::Null, json!([alarm]), json!({}))
            .validate(&devs)
            .unwrap_err()
            .to_string();
        assert!(err.contains(why), "{err}");
    }
    let err = cfg_with(
        Value::Null,
        json!([]),
        json!({"cell_v_min": 3.6, "cell_v_max": 2.8}),
    )
    .validate(&devs)
    .unwrap_err()
    .to_string();
    assert!(err.contains("cell_v_min 必须小于"), "{err}");
    let err = cfg_with(json!({"device": "nope"}), json!([]), json!({}))
        .validate(&devs)
        .unwrap_err()
        .to_string();
    assert!(err.contains("nope"), "{err}");
}

fn devices() -> std::collections::HashSet<String> {
    ["d1", "d2", "bms1"].into_iter().map(String::from).collect()
}

#[test]
fn bms_limits_tighten_unit_capability_and_fill_missing_soc() {
    let mut r = rig(cfg_with(bms_points(), json!([]), json!({})));
    bms_ok(&mut r, 3.2, 3.3, 30.0);
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert_eq!(u.health, Health::Online);
    let bms = u.bms.as_ref().unwrap();
    assert!(bms.available);
    assert_eq!(bms.p_limits(), (Some(80.0), Some(80.0)));
    // PCS 上报 100 kW，BMS 允许 80 kW：取小值。
    assert_eq!((u.p_max_chg, u.p_max_dis), (Some(80.0), Some(80.0)));

    // 放电 180 kW：u1 只能承担 80，余下由 u2 承担 100。
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, 180.0, 0);
    let (st, _) = r.step(100);
    assert_eq!(st.units[0].p_alloc, Some(80.0));
    assert_eq!(st.units[1].p_alloc, Some(100.0));
}

#[test]
fn bms_point_missing_marks_unit_unbound_when_read_through_pcs() {
    let mut r = rig(cfg_with(bms_points(), json!([]), json!({})));
    // 不写 BMS 点：经 PCS 转发的 BMS 点缺失，单元未绑定（点表与映射不一致）。
    let (st, _) = r.step(0);
    assert_eq!(st.units[0].health, Health::Unbound);
}

#[test]
fn external_bms_loss_blocks_both_directions_but_keeps_unit_online() {
    let bms = json!({"device": "bms1", "points": {"cell_v_min": "vmin", "cell_v_max": "vmax"}});
    let mut r = rig(cfg_with(bms, json!([]), lfp()));
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, 100.0, 0);
    // bms1 尚无数据：u1 在线但禁充禁放，全部功率给 u2。
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert_eq!(u.health, Health::Online);
    assert!(u.chg_blocked && u.dis_blocked);
    assert!(
        u.block_reasons[0].contains("BMS 数据不可用"),
        "{:?}",
        u.block_reasons
    );
    assert_eq!(st.units[0].p_alloc, Some(0.0));
    assert_eq!(st.units[1].p_alloc, Some(100.0));
    assert_ne!(st.control.protect_code & protect_code::DISCHARGE_BLOCKED, 0);

    r.sim.set("bms1", &[("vmin", 3.2), ("vmax", 3.3)]);
    let (st, _) = r.step(100);
    assert!(!st.units[0].chg_blocked && !st.units[0].dis_blocked);
    assert_eq!(st.control.protect_code & protect_code::DISCHARGE_BLOCKED, 0);
}

#[test]
fn cell_voltage_limits_block_with_hysteresis() {
    let mut r = rig(cfg_with(bms_points(), json!([]), lfp()));
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, 100.0, 0);

    bms_ok(&mut r, 2.80, 3.30, 30.0); // 最低单体到 2.8 V：禁放
    let (st, _) = r.step(0);
    assert!(st.units[0].dis_blocked && !st.units[0].chg_blocked);
    assert_eq!(st.units[0].block_reasons, ["单体欠压"]);
    assert_eq!(st.units[0].p_alloc, Some(0.0), "u1 不放电");
    assert_eq!(st.units[1].p_alloc, Some(100.0));

    bms_ok(&mut r, 2.83, 3.30, 30.0); // 回升但未过回差 2.85：保持
    let (st, _) = r.step(100);
    assert!(st.units[0].dis_blocked);
    bms_ok(&mut r, 2.86, 3.30, 30.0);
    let (st, _) = r.step(200);
    assert!(!st.units[0].dis_blocked, "过回差后恢复");

    // 禁放时仍允许充电。
    bms_ok(&mut r, 2.80, 3.30, 30.0);
    r.write(WritePoint::PSet, -150.0, 300);
    let (st, _) = r.step(300);
    // 按可充容量比例：u1 受 BMS 限到 80 kW，u2 为 100 kW。
    let a = st.units[0].p_alloc.unwrap();
    assert!((a - (-150.0 * 80.0 / 180.0)).abs() < 1e-9, "{a}");

    bms_ok(&mut r, 3.2, 3.60, 30.0); // 最高单体到 3.6 V：禁充
    let (st, _) = r.step(400);
    assert!(st.units[0].chg_blocked && !st.units[0].dis_blocked);
    assert_eq!(st.units[0].p_alloc, Some(0.0));

    bms_ok(&mut r, 3.2, 3.3, 55.0); // 过温：禁充禁放
    let (st, _) = r.step(500);
    assert!(st.units[0].chg_blocked && st.units[0].dis_blocked);
}

#[test]
fn alarm_levels_warn_block_or_latch() {
    let mut r = rig(cfg_with(Value::Null, alarms3(), json!({})));
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, -100.0, 0); // 充电
    let (st, _) = r.step(0);
    assert_eq!(st.units[0].alarm_level, 0);

    // 1 级：只告警，不影响分配。
    r.sim.set("d1", &[("a1", 1.0)]);
    let (st, _) = r.step(100);
    assert_eq!(st.units[0].alarm_level, 1);
    assert_eq!(st.units[0].alarms, ["风扇告警"]);
    assert!(!st.units[0].chg_blocked);
    assert_eq!(st.units[0].p_alloc, Some(-50.0));

    // 2 级（位掩码 4）：其他位不触发；第 2 位置位后禁充。
    r.sim.set("d1", &[("a2", 3.0)]);
    let (st, _) = r.step(200);
    assert_eq!(st.units[0].alarm_level, 1);
    r.sim.set("d1", &[("a2", 4.0)]);
    let (st, _) = r.step(300);
    assert_eq!(st.units[0].alarm_level, 2);
    assert!(st.units[0].chg_blocked && !st.units[0].dis_blocked);
    assert_eq!(st.units[0].p_alloc, Some(0.0));
    assert_eq!(st.units[1].p_alloc, Some(-100.0));
    // 2 级不锁存：消除即恢复。
    r.sim.set("d1", &[("a2", 0.0)]);
    let (st, _) = r.step(400);
    assert!(!st.units[0].chg_blocked);

    // 3 级：按故障锁存，告警消除后仍锁存，故障复归后恢复。
    r.sim.set("d1", &[("a3", 1.0)]);
    let (st, _) = r.step(500);
    assert_eq!(st.units[0].health, Health::Faulted);
    assert!(st.units[0].reason.as_deref().unwrap().contains("直流过压"));
    assert_ne!(st.control.protect_code & protect_code::UNIT_FAULT, 0);
    assert_eq!(st.units[0].p_alloc, Some(0.0));
    r.sim.set("d1", &[("a3", 0.0)]);
    let (st, _) = r.step(600);
    assert_eq!(st.units[0].health, Health::Online);
    assert_eq!(st.units[0].p_alloc, Some(0.0), "锁存未复归");
    r.write(WritePoint::FaultReset, 1.0, 700);
    let (st, _) = r.step(700);
    assert_eq!(st.units[0].p_alloc, Some(-50.0));
}

#[test]
fn alarm_and_block_changes_are_recorded_as_events() {
    let mut r = rig(cfg_with(Value::Null, alarms3(), json!({})));
    let (prev, _) = r.step(0);
    r.sim.set("d1", &[("a2", 4.0)]);
    let (next, _) = r.step(100);
    let msgs: Vec<_> = collector_control::events::diff(&prev, &next)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert!(
        msgs.contains(&"单元 u1 告警：绝缘降低".to_string()),
        "{msgs:?}"
    );
    assert!(
        msgs.iter()
            .any(|m| m.starts_with("单元 u1 正常 → 禁充（绝缘降低）")),
        "{msgs:?}"
    );

    r.sim.set("d1", &[("a2", 0.0)]);
    let (after, _) = r.step(200);
    let msgs: Vec<_> = collector_control::events::diff(&next, &after)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert!(
        msgs.contains(&"单元 u1 告警消除：绝缘降低".to_string()),
        "{msgs:?}"
    );
    assert!(
        msgs.contains(&"单元 u1 禁充 → 正常".to_string()),
        "{msgs:?}"
    );
}

#[test]
fn emu_publishes_alarm_block_and_bms_points() {
    let cfg = cfg_with(bms_points(), alarms3(), lfp());
    let table = EmuTable::new(&cfg);
    let mut r = rig(cfg);
    bms_ok(&mut r, 2.8, 3.3, 30.0);
    r.sim.set("d1", &[("a1", 1.0)]);
    let (st, _) = r.step(0);
    let pts = table.render(&st);
    let val = |id: u32| {
        pts.iter()
            .find(|p| p.id == id)
            .unwrap_or_else(|| panic!("{id}"))
            .value
            .as_f64()
            .unwrap()
    };
    assert_eq!(val(3114), 1.0, "u1 告警等级");
    assert_eq!(val(3117), 0.0, "u1 禁充");
    assert_eq!(val(3118), 1.0, "u1 禁放（欠压）");
    assert_eq!(val(3121), 50.0, "u1 BMS SOC");
    assert_eq!(val(3133), 2.8, "u1 单体最低电压");
    assert_eq!(val(2007), 1.0, "站内有告警");
    assert_eq!(val(2214), 0.0);
    assert_eq!(val(2215), 1.0);
    // 未映射的 BMS 字段不发布；u2 没有 BMS。
    assert!(!pts.iter().any(|p| p.id == 3124), "chg_p_limit 未映射");
    assert!(!pts.iter().any(|p| (3220..3240).contains(&p.id)));
}

/// 不配 SOC、不配 BMS 的单元。
fn unit_without_battery(id: &str, dev: &str, declare: Option<&str>) -> Value {
    let mut u = unit_json(id, dev);
    u["points"].as_object_mut().unwrap().remove("soc");
    if let Some(d) = declare {
        u["battery_data"] = json!(d);
    }
    u
}

#[test]
fn battery_data_none_runs_normally_without_soc() {
    let cfg = config_with(
        vec![
            unit_without_battery("u1", "d1", Some("none")),
            unit_json("u2", "d2"),
        ],
        json!({}),
    );
    cfg.validate(&devices()).unwrap();
    let mut r = Rig::new(cfg);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, 120.0, 0);
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert!(u.no_battery_data);
    assert_eq!(u.health, Health::Online);
    assert_eq!(u.soc, None);
    assert!(st.auto_permitted, "{:?}", st.auto_blockers);
    assert_eq!(st.units[0].p_alloc, Some(60.0), "按容量比例参与分配");
    // 站 SOC 只统计有 SOC 的单元。
    assert_eq!(st.totals.soc, Some(50.0));

    let events =
        collector_control::events::no_battery_data(&r_config(&[("u1", true), ("u2", false)]));
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].message,
        "单元 u1 声明无电池数据运行，SOC 与单体保护不生效"
    );
}

fn r_config(units: &[(&str, bool)]) -> collector_control::config::ControlConfig {
    let units = units
        .iter()
        .enumerate()
        .map(|(i, (id, none))| {
            unit_without_battery(id, &format!("d{}", i + 1), none.then_some("none"))
        })
        .collect();
    config_with(units, json!({}))
}

#[test]
fn undeclared_unit_without_battery_data_is_reported_as_blocker() {
    let mut r = Rig::new(config_with(
        vec![
            unit_without_battery("u1", "d1", None),
            unit_json("u2", "d2"),
        ],
        json!({}),
    ));
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    let (st, _) = r.step(0);
    assert!(!st.auto_permitted);
    assert!(
        st.auto_blockers
            .iter()
            .any(|b| b.contains("单元 u1 未配置 SOC 或 BMS") && b.contains("battery_data")),
        "{:?}",
        st.auto_blockers
    );
    assert!(!st.units[0].no_battery_data);
}

#[test]
fn battery_data_none_conflicts_with_soc_or_bms() {
    let mut u = unit_json("u1", "d1");
    u["battery_data"] = json!("none");
    let err = config_with(vec![u], json!({}))
        .validate(&devices())
        .unwrap_err()
        .to_string();
    assert!(err.contains("battery_data 为 none"), "{err}");

    let mut u = unit_without_battery("u1", "d1", Some("none"));
    u["bms"] = json!({"points": {}});
    assert!(
        config_with(vec![u], json!({}))
            .validate(&devices())
            .is_err()
    );

    let mut u = unit_json("u1", "d1");
    u["battery_data"] = json!("maybe");
    assert!(
        serde_json::from_value::<collector_control::config::ControlConfig>(
            json!({"version": 1, "units": [u]})
        )
        .is_err()
    );
}

/// 接入检查未通过时：拒绝切到自动、投入 AGC/AVC；退出方向与其他写入不受影响。
#[test]
fn admission_blocks_entering_auto_while_blockers_exist() {
    use collector_control::command::{EmuAdmission, check_auto_permitted};
    use collector_core::command::{AdmissionPolicy, Command, CommandError, Origin};
    use collector_core::core::point::{DownDataPoint, Val};

    let mut r = Rig::new(config_with(
        vec![unit_without_battery("u1", "d1", None)],
        json!({}),
    ));
    r.sim.unit("d1", 0.0, true);
    let (mut st, _) = r.step(0);
    assert!(!st.auto_permitted);
    st.control.ready = true;

    for (p, v) in [
        (WritePoint::Mode, 1.0),
        (WritePoint::AgcEnable, 1.0),
        (WritePoint::AvcEnable, 1.0),
    ] {
        let err = check_auto_permitted(p, v, &st).unwrap_err();
        assert!(
            err.contains("接入检查未通过") && err.contains("u1"),
            "{err}"
        );
    }
    for (p, v) in [
        (WritePoint::Mode, 0.0),
        (WritePoint::AgcEnable, 0.0),
        (WritePoint::AvcEnable, 0.0),
        (WritePoint::PSet, 50.0),
        (WritePoint::RunCmd, 1.0),
    ] {
        assert!(check_auto_permitted(p, v, &st).is_ok(), "{p:?}={v}");
    }

    // 经命令入口：拒绝并给出原因。
    let (_tx, rx) = tokio::sync::watch::channel(std::sync::Arc::new(st.clone()));
    let policy = EmuAdmission::new(rx);
    let cmd = Command {
        device: "emu".into(),
        point: DownDataPoint::by_id(4101, Val::F64(1.0)),
    };
    match policy.check(Origin::Api, &cmd) {
        Err(CommandError::Rejected(msg)) => assert!(msg.contains("接入检查未通过"), "{msg}"),
        other => panic!("应拒绝: {other:?}"),
    }

    // 声明无电池数据后不再阻碍。
    let mut r = Rig::new(config_with(
        vec![unit_without_battery("u1", "d1", Some("none"))],
        json!({}),
    ));
    r.sim.unit("d1", 0.0, true);
    let (st, _) = r.step(0);
    assert!(
        check_auto_permitted(WritePoint::Mode, 1.0, &st).is_ok(),
        "{:?}",
        st.auto_blockers
    );
}

#[test]
fn all_zero_bms_is_invalid_not_cell_undervoltage() {
    // 经 PCS 转发：PCS 与 BMS 断链后 BMS 点全报 0。单元保持在线，但按 BMS 数据无效禁充禁放。
    let mut r = rig(cfg_with(bms_points(), json!([]), lfp()));
    r.write(WritePoint::RunCmd, 1.0, 0);
    r.write(WritePoint::PSet, 100.0, 0);
    r.sim.set(
        "d1",
        &[
            ("bsoc", 0.0),
            ("bv", 0.0),
            ("bci", 0.0),
            ("bdi", 0.0),
            ("vmax", 0.0),
            ("vmin", 0.0),
            ("tmax", 0.0),
            ("tmin", 0.0),
        ],
    );
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert_eq!(
        u.health,
        Health::Online,
        "不因 BMS 全为 0 判单元离线或未绑定"
    );
    let bms = u.bms.as_ref().unwrap();
    assert!(!bms.available);
    assert_eq!(bms.reason.as_deref(), Some("BMS 数据无效（全为 0）"));
    assert!(u.chg_blocked && u.dis_blocked);
    assert_eq!(u.block_reasons, ["BMS 数据不可用：BMS 数据无效（全为 0）"]);
    assert!(
        !u.block_reasons.iter().any(|r| r.contains("欠压")),
        "{:?}",
        u.block_reasons
    );
    assert_eq!(u.p_alloc, Some(0.0));
    assert_eq!(st.units[1].p_alloc, Some(100.0));

    // 温度、状态、SOC 为 0 但电压正常：不判无效（最高温度 0 ℃ 合法；最低温度 10 ℃ 避开低温禁充）。
    r.sim.set(
        "d1",
        &[
            ("bsoc", 0.0),
            ("bv", 1000.0),
            ("bci", 0.0),
            ("bdi", 0.0),
            ("vmax", 3.3),
            ("vmin", 3.2),
            ("tmax", 0.0),
            ("tmin", 10.0),
        ],
    );
    let (st, _) = r.step(100);
    let u = &st.units[0];
    assert!(u.bms.as_ref().unwrap().available);
    assert!(!u.chg_blocked && !u.dis_blocked);
}

#[test]
fn all_zero_bms_with_only_limits_mapped_is_invalid() {
    // 只映射限值类点：全为 0 视为 BMS 数据无效（充、放限值同时为 0 不是正常电池）。
    let bms = json!({"points": {"chg_i_limit": "bci", "dis_i_limit": "bdi", "state": "bs"}});
    let mut r = rig(cfg_with(bms, json!([]), json!({})));
    r.sim.set("d1", &[("bs", 0.0), ("bci", 0.0), ("bdi", 0.0)]);
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert_eq!(u.health, Health::Online);
    assert!(!u.bms.as_ref().unwrap().available);
    assert!(u.chg_blocked && u.dis_blocked);

    // 只有充电限值为 0（电池充满）：合法。
    r.sim.set("d1", &[("bs", 2.0), ("bci", 0.0), ("bdi", 80.0)]);
    let (st, _) = r.step(100);
    assert!(st.units[0].bms.as_ref().unwrap().available);
    assert!(!st.units[0].chg_blocked && !st.units[0].dis_blocked);
}

#[test]
fn external_bms_all_zero_is_invalid() {
    let bms = json!({"device": "bms1", "points": {"cell_v_min": "vmin", "cell_v_max": "vmax"}});
    let mut r = rig(cfg_with(bms, json!([]), lfp()));
    r.sim.set("bms1", &[("vmin", 0.0), ("vmax", 0.0)]);
    let (st, _) = r.step(0);
    let u = &st.units[0];
    assert_eq!(u.health, Health::Online);
    assert_eq!(
        u.bms.as_ref().unwrap().reason.as_deref(),
        Some("BMS 数据无效（全为 0）")
    );
    assert!(u.chg_blocked && u.dis_blocked);
    assert_eq!(u.block_reasons, ["BMS 数据不可用：BMS 数据无效（全为 0）"]);
}
