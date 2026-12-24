//! P5：规划层（计划曲线、削峰填谷、需量控制）、持久化与重启恢复。

use std::collections::HashSet;
use std::time::Duration;

use chrono::NaiveDate;
use collector_control::command::WritePoint;
use collector_control::schedule::{
    CurveRule, CurveSegment, PeriodType, PlanCurve, Prices, Tariff, TariffPeriod,
};
use collector_control::store::Persisted;
use collector_control::{ScheduleError, Store};
use collector_core::center::DataCenter;
use collector_core::command::{CommandService, Origin};
use collector_core::core::point::{DownDataPoint, Val};
use serde_json::json;

mod common;
use common::*;

fn at(h: u32, m: u32) -> chrono::NaiveDateTime {
    // 2026-12-28 是周一
    NaiveDate::from_ymd_opt(2026, 12, 28)
        .unwrap()
        .and_hms_opt(h, m, 0)
        .unwrap()
}

fn tariff() -> Tariff {
    Tariff {
        periods: vec![
            TariffPeriod {
                start: 0,
                end: 480,
                period_type: PeriodType::Valley,
            },
            TariffPeriod {
                start: 480,
                end: 1440,
                period_type: PeriodType::Peak,
            },
        ],
        prices: Prices {
            valley: Some(0.3),
            peak: Some(1.1),
            ..Default::default()
        },
    }
}

fn weekday_curve(id: u32, p_morning: f64, p_afternoon: f64) -> PlanCurve {
    PlanCurve {
        id,
        name: format!("曲线{id}"),
        enabled: true,
        rule: CurveRule::Weekdays {
            days: vec![1, 2, 3, 4, 5],
        },
        segments: vec![
            CurveSegment {
                start: 0,
                end: 720,
                p_kw: p_morning,
            },
            CurveSegment {
                start: 720,
                end: 1440,
                p_kw: p_afternoon,
            },
        ],
    }
}

fn auto_rig() -> Rig {
    let mut r = Rig::new(config(2));
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.write(WritePoint::Mode, 1.0, 0);
    r
}

// ---------------------------------------------------------------- 规划层

#[test]
fn auto_mode_follows_plan_curve_by_time_of_day() {
    let mut r = auto_rig();
    r.ctl
        .set_schedule(Tariff::default(), vec![weekday_curve(3, 80.0, -60.0)]);
    r.write(WritePoint::AutoStrategy, 1.0, 0);
    r.ctl.set_wall_clock(at(9, 0));
    let (st, _) = r.step(0);
    assert_eq!(st.control.target_p, Some(80.0));
    assert_eq!(st.control.plan_source, 10_003);
    r.ctl.set_wall_clock(at(13, 0));
    let (st, _) = r.step(100);
    assert_eq!(st.control.target_p, Some(-60.0));
    // 周日没有生效曲线 → 待机
    r.ctl.set_wall_clock(at(13, 0) - chrono::Duration::days(1));
    let (st, _) = r.step(200);
    assert_eq!(
        (st.control.target_p, st.control.plan_source),
        (Some(0.0), 0)
    );
}

#[test]
fn auto_mode_peak_shaving_uses_tariff() {
    let mut r = auto_rig();
    r.ctl.set_schedule(tariff(), vec![]);
    r.write(WritePoint::AutoStrategy, 2.0, 0);
    r.ctl.set_wall_clock(at(3, 0));
    let (st, _) = r.step(0);
    assert_eq!(st.control.target_p, Some(-200.0), "谷时段满功率充电");
    assert_eq!(st.control.plan_source, 2004);
    r.ctl.set_wall_clock(at(10, 0));
    let (st, _) = r.step(100);
    assert_eq!(st.control.target_p, Some(200.0), "峰时段满功率放电");
}

#[test]
fn manual_setpoint_is_rejected_in_auto_and_ignored_by_planner() {
    let mut r = auto_rig();
    r.ctl.set_schedule(tariff(), vec![]);
    r.write(WritePoint::AutoStrategy, 2.0, 0);
    r.ctl.set_wall_clock(at(10, 0));
    let (st, _) = r.step(0);
    assert_eq!(st.control.target_p, Some(200.0));
    // 切回手动：规划失效，使用手动给定（0）
    r.write(WritePoint::Mode, 0.0, 100);
    let (st, _) = r.step(100);
    assert_eq!(st.control.target_p, Some(0.0));
    assert_eq!(st.control.plan_p, None);
}

#[test]
fn demand_limit_caps_valley_charging() {
    let mut cfg = config(2);
    cfg.grid = Some(
        serde_json::from_value(json!({"device": "meter", "p": "gp", "sign_confirmed": true}))
            .unwrap(),
    );
    let mut r = Rig::new(cfg);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("meter", &[("gp", -250.0)]); // 负荷 250
    r.write(WritePoint::Mode, 1.0, 0);
    r.write(WritePoint::AutoStrategy, 2.0, 0);
    r.write(WritePoint::DemandLimit, 300.0, 0);
    r.ctl.set_schedule(tariff(), vec![]);
    r.ctl.set_wall_clock(at(3, 0));
    let (st, _) = r.step(0);
    // 谷时段想充 200，但取电上限 300 − 负荷 250 = 最多充 50
    assert_eq!(st.control.target_p, Some(-50.0));
    assert_eq!(st.control.demand_derate, Some(150.0));
}

#[test]
fn demand_strategy_discharges_the_excess_load() {
    let mut cfg = config(2);
    cfg.grid = Some(
        serde_json::from_value(json!({"device": "meter", "p": "gp", "sign_confirmed": true}))
            .unwrap(),
    );
    let mut r = Rig::new(cfg);
    r.write(WritePoint::PowerRamp, 0.0, 0);
    r.sim.unit("d1", 0.0, true);
    r.sim.unit("d2", 0.0, true);
    r.sim.set("meter", &[("gp", -340.0)]);
    r.write(WritePoint::Mode, 1.0, 0);
    r.write(WritePoint::AutoStrategy, 3.0, 0);
    r.write(WritePoint::DemandLimit, 300.0, 0);
    r.ctl.set_wall_clock(at(10, 0));
    let (st, _) = r.step(0);
    assert_eq!(st.control.target_p, Some(40.0));
    assert_eq!(st.control.plan_source, 3000);
}

// ---------------------------------------------------------------- 持久化

#[test]
fn persisted_round_trips_through_controller_state() {
    let mut r = Rig::new(config(1));
    r.sim.unit("d1", 0.0, true);
    r.write(WritePoint::SocMin, 15.0, 0);
    r.write(WritePoint::AntirefluxEnable, 1.0, 0);
    r.write(WritePoint::PowerRamp, 33.0, 0);
    r.write(WritePoint::SocBalanceCtrl, 6.0, 0);
    r.write(WritePoint::AutoStrategy, 2.0, 0);
    r.write(WritePoint::EStop, 1.0, 0);
    r.write(WritePoint::Mode, 1.0, 0);
    r.write(WritePoint::PSet, 0.0, 0);
    let p = r.ctl.persisted();

    let mut fresh = Rig::new(config(1));
    fresh.ctl.restore(&p);
    fresh.sim.unit("d1", 0.0, true);
    let (st, _) = fresh.step(0);
    let c = &st.control;
    assert_eq!(
        (c.soc_min, c.power_ramp, c.soc_balance_ctrl, c.auto_strategy),
        (15.0, 33.0, 6, 2)
    );
    assert!(c.antireflux_enable);
    assert!(c.estop_active && c.protect_latched, "急停锁存跨重启保持");
    assert_eq!(c.mode.code(), 0, "控制模式不保存，重启回到手动");
    assert_eq!(c.authority.code(), 0, "控制权回到就地");
}

#[test]
fn persisted_tolerates_old_or_partial_data() {
    let p: Persisted = serde_json::from_str(r#"{"soc_min": 20.0, "unknown_future_field": 1}"#)
        .expect("缺字段用默认值，多余字段忽略");
    assert_eq!(p.soc_min, 20.0);
    assert_eq!(p.soc_max, 90.0);
}

#[tokio::test]
async fn store_keeps_params_tariff_and_curves() {
    let store = memory_store().await;
    assert!(store.load_params().await.unwrap().is_none());
    let p = Persisted {
        estop_active: true,
        ..Default::default()
    };
    store.save_params(&p).await.unwrap();
    assert_eq!(store.load_params().await.unwrap(), Some(p));

    store.save_tariff(&tariff(), Some("admin")).await.unwrap();
    assert_eq!(store.load_tariff().await.unwrap(), tariff());

    let id = store
        .save_curve(&weekday_curve(0, 1.0, 2.0), None)
        .await
        .unwrap();
    assert!(id > 0);
    let mut c = weekday_curve(id, 5.0, 6.0);
    store.save_curve(&c, None).await.unwrap();
    let all = store.load_curves().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].segments[0].p_kw, 5.0);
    c.id = 999;
    assert!(store.save_curve(&c, None).await.is_err());
    store.delete_curve(id).await.unwrap();
    assert!(store.delete_curve(id).await.is_err());
}

// ---------------------------------------------------------------- 运行时：重启恢复与规划数据管理

fn leak() -> &'static DataCenter {
    Box::leak(Box::new(DataCenter::new(4)))
}

async fn boot(
    center: &'static DataCenter,
    store: Store,
) -> (
    collector_control::ControlHandle,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let devices: HashSet<String> = ["d1".to_string()].into();
    let token = tokio_util::sync::CancellationToken::new();
    let (h, task) =
        collector_control::start(config(1), &devices, center, store, token.clone(), None)
            .await
            .unwrap();
    (h, token, tokio::spawn(task))
}

async fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !f() {
        assert!(std::time::Instant::now() < deadline, "等待超时: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn estop_and_limits_survive_runtime_restart() {
    let store = memory_store().await;
    let center = leak();
    let put = || {
        let pts = ["p", "q", "fault", "pmd", "pmc", "soc", "run"]
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let v = match *k {
                    "pmd" | "pmc" => 100.0,
                    "soc" => 50.0,
                    "run" => 1.0,
                    _ => 0.0,
                };
                collector_core::core::point::DataPoint::new(
                    i as u32 + 1,
                    Val::F64(v),
                    collector_core::core::point::PointMeta::new(*k, *k).into_shared(),
                )
            })
            .collect();
        center.ingest("d1", pts);
    };
    put();

    let (h, token, join) = boot(center, store.clone()).await;
    let commands = CommandService::default();
    commands.install(h.admission());
    let w = |id: u32, v: f64| DownDataPoint::by_id(id, Val::F64(v));
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(4105, 25.0))
        .unwrap();
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(5003, 1.0))
        .unwrap();
    wait("急停生效", || h.state().control.estop_active).await;
    wait("参数写库", || {
        futures_block(store.load_params())
            .ok()
            .flatten()
            .is_some_and(|p| p.estop_active && p.soc_min == 25.0)
    })
    .await;
    token.cancel();
    join.await.unwrap();

    // 重启：急停锁存与 SOC 下限恢复
    put();
    let (h, token, join) = boot(center, store.clone()).await;
    let c = &h.state().control;
    assert!(c.estop_active && c.protect_latched, "重启后急停仍锁存");
    assert_eq!(c.soc_min, 25.0);
    let commands = CommandService::default();
    commands.install(h.admission());
    assert!(
        commands
            .submit_one(center, Origin::Api, "emu".into(), w(5001, 1.0))
            .is_err(),
        "锁存中拒绝启动"
    );
    commands
        .submit_one(center, Origin::Api, "emu".into(), w(5002, 1.0))
        .unwrap();
    wait("复归", || !h.state().control.estop_active).await;
    token.cancel();
    join.await.unwrap();
    assert!(
        !store.load_params().await.unwrap().unwrap().estop_active,
        "复归也被保存"
    );
}

/// 在异步测试的轮询闭包里同步等待一个小查询。
fn futures_block<F: std::future::Future>(f: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(f))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_service_validates_persists_and_applies_immediately() {
    let store = memory_store().await;
    let center = leak();
    let (h, token, join) = boot(center, store.clone()).await;
    let svc = h.schedule();

    // 电价：校验失败不保存
    let mut bad = tariff();
    bad.periods[1].end = 1400;
    assert!(matches!(
        svc.set_tariff(bad, None).await,
        Err(ScheduleError::Invalid(_))
    ));
    svc.set_tariff(tariff(), Some("admin")).await.unwrap();
    assert_eq!(svc.current().tariff, tariff());
    assert_eq!(store.load_tariff().await.unwrap(), tariff());

    // 曲线：新建、冲突、更新、删除
    let id = svc
        .save_curve(weekday_curve(0, 10.0, 20.0), None)
        .await
        .unwrap();
    let err = svc
        .save_curve(weekday_curve(0, 1.0, 1.0), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("同时生效"), "{err}");
    let mut weekend = weekday_curve(0, 1.0, 1.0);
    weekend.rule = CurveRule::Weekdays { days: vec![6, 7] };
    let id2 = svc.save_curve(weekend, None).await.unwrap();
    svc.save_curve(weekday_curve(id, 30.0, 40.0), None)
        .await
        .unwrap();
    assert_eq!(svc.current().curves.len(), 2);
    assert_eq!(svc.current().curves[0].segments[0].p_kw, 30.0);
    let mut too_big = weekday_curve(id, 999.0, 0.0);
    too_big.name = "x".into();
    assert!(svc.save_curve(too_big, None).await.is_err(), "超出额定");
    assert!(
        svc.save_curve(weekday_curve(12345, 1.0, 1.0), None)
            .await
            .is_err(),
        "不存在"
    );
    svc.delete_curve(id2).await.unwrap();
    assert_eq!(store.load_curves().await.unwrap().len(), 1);

    token.cancel();
    join.await.unwrap();

    // 重启后从库中加载
    let (h, token, join) = boot(center, store.clone()).await;
    assert_eq!(h.schedule().current().curves.len(), 1);
    assert_eq!(h.schedule().current().tariff, tariff());
    token.cancel();
    join.await.unwrap();
}
