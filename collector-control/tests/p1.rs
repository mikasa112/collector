use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_control::config::{ConfigError, ControlConfig};
use collector_control::emu::{EmuTable, UnitField, unit_point_id};
use collector_control::input::Sampler;
use collector_control::model::Health;
use collector_core::center::DataCenter;
use collector_core::core::point::{COMM_STATUS_ID, DataPoint, PointMeta, Quality, Val};
use serde_json::{Value, json};

async fn memory_store() -> collector_control::Store {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    collector_control::Store::open(pool).await.unwrap()
}

fn devices(ids: &[&str]) -> HashSet<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

fn unit_json(id: &str, device: &str) -> Value {
    json!({
        "id": id, "kind": "pcs", "device": device,
        "capabilities": {"p_ctrl": true, "charge": true, "discharge": true},
        "points": {
            "p_actual": {"key": "p", "scale": 0.1, "sign": -1},
            "p_set": "pset", "fault": "fault",
            "p_max_dis": "pmd", "p_max_chg": "pmc", "soc": "soc"
        },
        "p_rated_kw": 100.0, "sign_confirmed": true
    })
}

fn config_json(units: Vec<Value>) -> Value {
    json!({
        "version": 7, "sample_interval_ms": 50, "stale_after_ms": 60,
        "grid": {"device": "meter", "p": "gp", "freq": "hz", "sign_confirmed": true},
        "units": units
    })
}

fn config(units: Vec<Value>) -> ControlConfig {
    serde_json::from_value(config_json(units)).unwrap()
}

fn put(center: &DataCenter, dev: &str, points: &[(&str, f64)]) {
    let pts = points
        .iter()
        .enumerate()
        .map(|(i, (key, v))| {
            DataPoint::new(
                i as u32 + 1,
                Val::F64(*v),
                PointMeta::new(*key, *key).into_shared(),
            )
        })
        .collect();
    center.ingest(dev, pts);
}

const UNIT_OK: [(&str, f64); 6] = [
    ("p", 500.0),
    ("fault", 0.0),
    ("pmd", 80.0),
    ("pmc", 60.0),
    ("soc", 50.0),
    ("pset", 0.0),
];

fn sample(cfg: ControlConfig, center: &DataCenter) -> collector_control::model::StationState {
    Sampler::new(Arc::new(cfg)).sample(center, Instant::now())
}

#[test]
fn config_accepts_shorthand_and_full_bindings() {
    let cfg = config(vec![unit_json("pcs1", "pcs1_dev")]);
    cfg.validate(&devices(&["pcs1_dev", "meter"])).unwrap();
    let p = &cfg.units[0].points;
    assert_eq!(
        (
            p.p_actual.as_ref().unwrap().sign,
            p.p_actual.as_ref().unwrap().scale
        ),
        (-1, 0.1)
    );
    assert_eq!(p.fault.as_ref().unwrap().key, "fault");
    assert_eq!(p.fault.as_ref().unwrap().sign, 1);
    assert_eq!(p.p_actual.as_ref().unwrap().apply(500.0), -50.0);
}

#[test]
fn config_reports_every_problem_at_once() {
    let mut bad = unit_json("pcs 1", "ghost");
    bad["points"].as_object_mut().unwrap().remove("p_set");
    bad["points"]["p_actual"]["sign"] = json!(2);
    bad["points"]["soc"] = json!({"key": "soc", "scale": 0.0});
    let dup_a = unit_json("same", "pcs1_dev");
    let dup_b = unit_json("same", "emu");
    let mut cfg = config_json(vec![bad, dup_a, dup_b]);
    cfg["stale_after_ms"] = json!(10);
    let cfg: ControlConfig = serde_json::from_value(cfg).unwrap();
    let Err(ConfigError::Invalid(errors)) = cfg.validate(&devices(&["pcs1_dev", "meter"])) else {
        panic!("expected validation errors");
    };
    let all = errors.join("\n");
    for needle in [
        "stale_after_ms 必须大于",
        "id 只能包含",
        "设备 `ghost` 不在项目设备列表中",
        "缺少 points.p_set",
        "sign 只能是 1 或 -1",
        "scale 必须是非零有限数",
        "id 重复",
        "不能把 `emu` 自身作为被控设备",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
}

#[test]
fn config_rejects_unknown_fields_and_units_without_direction() {
    let mut j = config_json(vec![unit_json("a", "pcs1_dev")]);
    j["unexpected"] = json!(1);
    assert!(serde_json::from_value::<ControlConfig>(j).is_err());
    let mut u = unit_json("a", "pcs1_dev");
    u["points"]["p_actual"] = json!({"key": "p", "bogus": 1});
    assert!(serde_json::from_value::<ControlConfig>(config_json(vec![u])).is_err());

    let mut u = unit_json("a", "pcs1_dev");
    u["capabilities"] = json!({"p_ctrl": true});
    let cfg = config(vec![u]);
    let Err(ConfigError::Invalid(e)) = cfg.validate(&devices(&["pcs1_dev", "meter"])) else {
        panic!()
    };
    assert!(e.iter().any(|m| m.contains("charge 或 discharge")));
}

#[test]
fn online_unit_applies_scale_and_sign_and_totals_count_only_online() {
    let center = DataCenter::new(4);
    put(&center, "d1", &UNIT_OK);
    put(
        &center,
        "d2",
        &[
            ("p", 300.0),
            ("fault", 0.0),
            ("pmd", 20.0),
            ("pmc", 10.0),
            ("soc", 70.0),
        ],
    );
    put(
        &center,
        "d3",
        &[
            ("p", 900.0),
            ("fault", 1.0),
            ("pmd", 5.0),
            ("pmc", 5.0),
            ("soc", 10.0),
        ],
    );
    put(&center, "meter", &[("gp", 12.0), ("hz", 50.01)]);
    let cfg = config(vec![
        unit_json("u1", "d1"),
        unit_json("u2", "d2"),
        unit_json("u3", "d3"),
    ]);
    let s = sample(cfg, &center);

    assert_eq!(s.units[0].health, Health::Online);
    assert_eq!(s.units[0].p, Some(-50.0)); // 500 × 0.1 × -1
    assert_eq!(s.units[2].health, Health::Faulted);
    assert_eq!(s.units[2].p, Some(-90.0), "故障单元保留实测值供过渡期使用");
    assert_eq!((s.totals.online, s.totals.faulted), (2, 1));
    assert_eq!(s.totals.p, Some(-170.0), "实测有功包含故障单元的实际出力");
    assert_eq!(s.totals.p_max_dis, Some(100.0), "可放功率只算在线单元");
    assert_eq!(s.totals.soc, Some((50.0 + 70.0 + 10.0) / 3.0));
    let grid = s.grid.unwrap();
    assert!(grid.fresh);
    assert_eq!((grid.p, grid.freq), (Some(12.0), Some(50.01)));
    assert!(s.auto_permitted, "{:?}", s.auto_blockers);
}

#[test]
fn unavailable_units_report_reason_and_no_numbers() {
    let center = DataCenter::new(8);
    // 无数据: d_none 从未采集
    // 点位缺失
    put(&center, "d_unbound", &[("p", 1.0), ("fault", 0.0)]);
    // 通讯中断
    put(&center, "d_comm", &UNIT_OK);
    center.ingest("d_comm", vec![DataPoint::comm_status(true)]);
    // 质量无效
    let bad = DataPoint::new(1, Val::F64(1.0), PointMeta::new("p", "p").into_shared())
        .with_quality(Quality::Invalid);
    center.ingest("d_bad", vec![bad]);
    put(&center, "meter", &[("gp", 0.0), ("hz", 50.0)]);

    let mut u_bad = unit_json("bad", "d_bad");
    u_bad["points"] = json!({"p_actual": "p", "p_set": "pset", "fault": "p"});
    let cfg = config(vec![
        unit_json("none", "d_none"),
        unit_json("unbound", "d_unbound"),
        unit_json("comm", "d_comm"),
        u_bad,
    ]);
    let s = sample(cfg, &center);
    let h: Vec<_> = s.units.iter().map(|u| u.health).collect();
    assert_eq!(
        h,
        [
            Health::Offline,
            Health::Unbound,
            Health::Offline,
            Health::Offline
        ]
    );
    assert!(
        s.units[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("尚无采集数据")
    );
    assert!(s.units[1].reason.as_deref().unwrap().contains("点位缺失"));
    assert!(s.units[2].reason.as_deref().unwrap().contains("通讯中断"));
    assert!(s.units[3].reason.as_deref().unwrap().contains("质量不可用"));
    assert!(s.units.iter().all(|u| u.p.is_none() && u.soc.is_none()));
    assert_eq!(
        (s.totals.online, s.totals.p),
        (0, None),
        "无在线单元时不用 0 冒充"
    );
    assert!(!s.auto_permitted);
    assert!(s.auto_blockers.iter().any(|b| b.contains("没有在线单元")));
}

#[test]
fn stale_data_is_not_used() {
    let center = DataCenter::new(4);
    put(&center, "d1", &UNIT_OK);
    put(&center, "meter", &[("gp", 5.0), ("hz", 50.0)]);
    let cfg = config(vec![unit_json("u1", "d1")]);
    let mut sampler = Sampler::new(Arc::new(cfg));
    assert_eq!(
        sampler.sample(&center, Instant::now()).units[0].health,
        Health::Online
    );
    std::thread::sleep(Duration::from_millis(90)); // 超过 stale_after_ms = 60
    let s = sampler.sample(&center, Instant::now());
    assert_eq!(s.units[0].health, Health::Offline);
    assert!(s.units[0].reason.as_deref().unwrap().contains("数据过期"));
    assert!(!s.grid.unwrap().fresh);
    // 恢复采集后立即恢复
    put(&center, "d1", &UNIT_OK);
    assert_eq!(
        sampler.sample(&center, Instant::now()).units[0].health,
        Health::Online
    );
}

#[test]
fn unconfirmed_signs_block_auto_mode() {
    let center = DataCenter::new(4);
    put(&center, "d1", &UNIT_OK);
    put(&center, "meter", &[("gp", 5.0), ("hz", 50.0)]);
    let mut u = unit_json("u1", "d1");
    u["sign_confirmed"] = json!(false);
    let mut j = config_json(vec![u]);
    j["grid"]["sign_confirmed"] = json!(false);
    let s = sample(serde_json::from_value(j).unwrap(), &center);
    assert!(!s.auto_permitted);
    assert!(
        s.auto_blockers
            .iter()
            .any(|b| b.contains("单元 u1 的功率符号未确认"))
    );
    assert!(
        s.auto_blockers
            .iter()
            .any(|b| b.contains("并网点功率符号未确认"))
    );
    assert_eq!(
        s.units[0].health,
        Health::Online,
        "未确认符号不影响读数，只阻止自动"
    );
}

#[test]
fn link_stats_follow_ingest_cadence_even_when_values_do_not_change() {
    let center = DataCenter::new(4);
    let cfg = config(vec![unit_json("u1", "d1")]);
    let mut sampler = Sampler::new(Arc::new(cfg));
    for _ in 0..4 {
        put(&center, "meter", &[("gp", 5.0), ("hz", 50.0)]); // 值恒定
        sampler.sample(&center, Instant::now());
        std::thread::sleep(Duration::from_millis(30));
    }
    let s = sampler.sample(&center, Instant::now());
    let link = s.link("meter").unwrap();
    assert_eq!(link.samples, 3);
    let mean = link.mean_ms.unwrap();
    assert!((25.0..120.0).contains(&mean), "mean = {mean}");
    assert!(link.max_ms >= mean);
    assert_eq!(s.link("d1").unwrap().samples, 0);
}

#[test]
fn emu_table_renders_stable_ids_and_marks_unavailable_points_invalid() {
    let center = DataCenter::new(4);
    put(&center, "d1", &UNIT_OK);
    let cfg = config(vec![unit_json("u1", "d1"), unit_json("u2", "d_none")]);
    let table = EmuTable::new(&cfg);
    let state = Sampler::new(Arc::new(cfg)).sample(&center, Instant::now());
    let points = table.render(&state);
    let catalog = table.monitor_points();
    assert_eq!(catalog.len(), points.len());
    for point in &points {
        let definition = catalog.iter().find(|p| p.id == point.id).unwrap();
        assert_eq!(definition.meta, point.meta);
    }
    use collector_control::emu::MonitorKind::{Yc, Yx};
    for id in [
        1013, 1301, 1701, 2101, 2108, 2109, 2110, 2211, 2213, 2301, 2302, 2305, 3101, 3108, 6005,
        6022, 6103,
    ] {
        assert_eq!(
            catalog.iter().find(|p| p.id == id).unwrap().kind,
            Yc,
            "{id}"
        );
    }
    for id in [
        2008,
        2106,
        2107,
        2201,
        2212,
        2303,
        3100,
        3106,
        3107,
        3113,
        6001,
        6020,
        6101,
        7101,
        COMM_STATUS_ID,
    ] {
        assert_eq!(
            catalog.iter().find(|p| p.id == id).unwrap().kind,
            Yx,
            "{id}"
        );
    }
    assert!(catalog.iter().all(|p| !(4000..6000).contains(&p.id)));

    let by_id = |id| {
        points
            .iter()
            .find(|p| p.id == id)
            .unwrap_or_else(|| panic!("point {id}"))
    };
    assert_eq!(unit_point_id(0, UnitField::P), 3101);
    assert_eq!(unit_point_id(1, UnitField::Health), 3200);
    assert_eq!(by_id(unit_point_id(0, UnitField::P)).value, Val::F64(-50.0));
    assert_eq!(
        by_id(unit_point_id(0, UnitField::P)).key.as_ref(),
        "unit.u1.p"
    );
    assert_eq!(
        by_id(unit_point_id(0, UnitField::P)).unit.as_deref(),
        Some("kW")
    );
    assert_eq!(by_id(unit_point_id(1, UnitField::Health)).value, Val::U8(1));
    let offline_p = by_id(unit_point_id(1, UnitField::P));
    assert_eq!(
        (offline_p.value.clone(), offline_p.quality),
        (Val::F64(0.0), Quality::Invalid)
    );
    assert_eq!(by_id(1013).quality, Quality::Good);
    assert_eq!(by_id(2108).value, Val::U32(7));
    assert_eq!(by_id(2101).value, Val::U32(2));
    let ids: HashSet<_> = points.iter().map(|p| p.id).collect();
    assert_eq!(ids.len(), points.len(), "点位编号不得重复");
    let keys: HashSet<_> = points.iter().map(|p| p.key.to_string()).collect();
    assert_eq!(keys.len(), points.len(), "点位 key 不得重复");
    let last = points.last().unwrap();
    assert_eq!((last.id, last.value.clone()), (COMM_STATUS_ID, Val::U8(0)));
}

#[tokio::test]
async fn runtime_publishes_emu_immediately_then_follows_data_and_marks_stop() {
    let center: &'static DataCenter = Box::leak(Box::new(DataCenter::new(4)));
    put(center, "d1", &UNIT_OK);
    put(center, "meter", &[("gp", 5.0), ("hz", 50.0)]);
    let token = tokio_util::sync::CancellationToken::new();
    let cfg = config(vec![unit_json("u1", "d1")]);
    let (handle, task) = collector_control::start(
        cfg,
        &devices(&["d1", "meter"]),
        center,
        memory_store().await,
        token.clone(),
        None,
    )
    .await
    .unwrap();

    // start 返回时 emu 已存在且读数正确，无需等待任务调度。
    assert_eq!(
        center.read_by_key("emu", "unit.u1.p").unwrap().value,
        Val::F64(-50.0)
    );
    assert_eq!(handle.state().totals.online, 1);
    let join = tokio::spawn(task);

    put(
        center,
        "d1",
        &[
            ("p", 1000.0),
            ("fault", 0.0),
            ("pmd", 80.0),
            ("pmc", 60.0),
            ("soc", 50.0),
            ("pset", 0.0),
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while center.read_by_key("emu", "unit.u1.p").unwrap().value != Val::F64(-100.0) {
        assert!(Instant::now() < deadline, "emu 没有跟随设备数据更新");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(center.subscribe("emu").is_some());
    assert!(center.has_downlink("emu"), "P2 起注册下行通道以接收写入");

    token.cancel();
    join.await.unwrap();
    assert!(!center.has_downlink("emu"), "停止后释放下行通道");
    assert_eq!(
        center.read("emu", COMM_STATUS_ID).unwrap().value,
        Val::U8(1)
    );
    assert_eq!(
        center.read_by_key("emu", "unit.u1.p").unwrap().quality,
        Quality::NoComm
    );
}

#[tokio::test]
async fn start_rejects_invalid_config_without_publishing() {
    let center: &'static DataCenter = Box::leak(Box::new(DataCenter::new(1)));
    let cfg = config(vec![unit_json("u1", "ghost")]);
    let token = tokio_util::sync::CancellationToken::new();
    let store = memory_store().await;
    assert!(
        collector_control::start(cfg, &devices(&["meter"]), center, store, token, None)
            .await
            .is_err()
    );
    assert!(center.dev_ids().is_empty());
}

#[test]
fn shipped_example_config_is_valid() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../config/control/示例.json");
    let cfg = ControlConfig::load(path).unwrap();
    cfg.validate(&devices(&["meter", "pcs1"])).unwrap();
    assert_eq!(
        cfg.units[0].points.p_actual.as_ref().unwrap().key,
        "activePower"
    );
}

#[test]
fn station_soc_is_energy_weighted_when_every_unit_has_rated_energy() {
    let center = DataCenter::new(4);
    put(&center, "d1", &UNIT_OK); // soc 50
    put(
        &center,
        "d2",
        &[
            ("p", 0.0),
            ("fault", 0.0),
            ("pmd", 1.0),
            ("pmc", 1.0),
            ("soc", 80.0),
        ],
    );
    let mut a = unit_json("a", "d1");
    let mut b = unit_json("b", "d2");
    a["e_rated_kwh"] = json!(100.0);
    b["e_rated_kwh"] = json!(300.0);
    let s = sample(config(vec![a, b.clone()]), &center);
    assert_eq!(s.totals.soc, Some((50.0 * 100.0 + 80.0 * 300.0) / 400.0));
    // 只要有一个单元没配置，就退回算术平均
    let s = sample(config(vec![unit_json("a", "d1"), b]), &center);
    assert_eq!(s.totals.soc, Some(65.0));
}

#[test]
fn sums_are_invalid_when_any_online_unit_lacks_the_value() {
    let center = DataCenter::new(4);
    put(
        &center,
        "d1",
        &[
            ("p", 10.0),
            ("q", 5.0),
            ("fault", 0.0),
            ("pmd", 1.0),
            ("pmc", 1.0),
            ("soc", 50.0),
        ],
    );
    put(&center, "d2", &UNIT_OK); // 没有映射 q
    let mut a = unit_json("a", "d1");
    a["points"]["q_actual"] = json!("q");
    let s = sample(config(vec![a, unit_json("b", "d2")]), &center);
    assert_eq!(s.totals.online, 2);
    assert_eq!(s.totals.q, None, "b 没有无功点，部分和不可当作全站值");
    assert!(s.totals.p.is_some());
}
