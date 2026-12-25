//! P2/P3 共用的测试工具：设备模拟与控制器驱动。
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_control::command::WritePoint;
use collector_control::config::ControlConfig;
use collector_control::controller::{Controller, Dispatch};
use collector_control::input::Sampler;
use collector_control::model::StationState;
use collector_core::center::DataCenter;
use collector_core::core::point::{DataPoint, PointMeta, PointRef, Val};
use serde_json::{Value, json};

pub fn unit_json(id: &str, device: &str) -> Value {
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

pub fn config_with(units: Vec<Value>, extra: Value) -> ControlConfig {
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

pub fn config(n: usize) -> ControlConfig {
    let units = (1..=n)
        .map(|i| unit_json(&format!("u{i}"), &format!("d{i}")))
        .collect();
    config_with(units, json!({}))
}

/// 设备模拟：每个设备一组点位，值可修改；pset 下发后可模拟 PCS 跟随。
pub struct Sim {
    pub center: DataCenter,
    ids: HashMap<(String, String), u32>,
}

impl Sim {
    pub fn new() -> Self {
        Self {
            center: DataCenter::new(8),
            ids: HashMap::new(),
        }
    }

    pub fn set(&mut self, dev: &str, values: &[(&str, f64)]) {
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
    pub fn unit(&mut self, dev: &str, p: f64, running: bool) {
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

pub struct Rig {
    pub config: Arc<ControlConfig>,
    pub sim: Sim,
    pub sampler: Sampler,
    pub ctl: Controller,
    pub t0: Instant,
    pub cmd: u32,
}

impl Rig {
    pub fn new(cfg: ControlConfig) -> Self {
        let cfg = Arc::new(cfg);
        let mut ctl = Controller::new(Arc::clone(&cfg));
        ctl.set_ready(true);
        // P2 的场景不看爬坡：速率设为不限（≤ 0）。爬坡在 p3.rs 中单独测试。
        ctl.apply_write(
            0,
            collector_control::command::Write {
                point: WritePoint::PowerRamp,
                value: 0.0,
            },
            Instant::now(),
        );
        Self {
            config: Arc::clone(&cfg),
            sim: Sim::new(),
            sampler: Sampler::new(Arc::clone(&cfg)),
            ctl,
            t0: Instant::now(),
            cmd: 0,
        }
    }

    /// 构建本装置的控制配置副本（用于建 `EmuTable` 等）。
    pub fn sampler_config(&self) -> ControlConfig {
        (*self.config).clone()
    }

    pub fn at(&self, ms: u64) -> Instant {
        self.t0 + Duration::from_millis(ms)
    }

    /// 走一个周期。采样时间用真实时间（采样器只用它判断过期），控制器用虚拟时间。
    pub fn step(&mut self, ms: u64) -> (StationState, Vec<(usize, Dispatch)>) {
        let mut st = self.sampler.sample(&self.sim.center, Instant::now());
        let out = self.ctl.step(&mut st, self.at(ms));
        (st, out)
    }

    pub fn write(&mut self, point: WritePoint, value: f64, ms: u64) {
        self.cmd += 1;
        self.ctl.apply_write(
            self.cmd,
            collector_control::command::Write { point, value },
            self.at(ms),
        );
    }
}

/// 从下发动作中取出 (设备, key) → 值。
pub fn sent(out: &[(usize, Dispatch)]) -> HashMap<(String, String), f64> {
    let mut m = HashMap::new();
    for (_, d) in out {
        for p in &d.points {
            let PointRef::Key(k) = &p.point else { panic!() };
            m.insert((d.device.clone(), k.clone()), p.value.as_f64().unwrap());
        }
    }
    m
}

pub fn get(m: &HashMap<(String, String), f64>, dev: &str, key: &str) -> Option<f64> {
    m.get(&(dev.to_string(), key.to_string())).copied()
}

/// 内存 SQLite：每次调用一个独立的空库。
pub async fn memory_store() -> collector_control::Store {
    // 单连接：`sqlite::memory:` 的每个连接都是独立的库。
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    collector_control::Store::open(pool).await.unwrap()
}
