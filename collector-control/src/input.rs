//! 从 DataCenter 采样并汇聚为 [`StationState`]。
//!
//! 数据可用性按设备判定：通讯状态点、最近采集时间、点位质量依次检查。过期或不可用的值
//! 一律记为 `None`，不使用旧值参与汇总。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use collector_core::center::DataCenter;
use collector_core::core::point::COMM_STATUS_ID;

use crate::config::{Binding, ControlConfig, GridConfig, UnitConfig};
use crate::model::{GridState, Health, LinkStat, StationState, Totals, UnitState};

/// 滑动平均权重：越大越跟随最近的采集间隔。
const LINK_EWMA_ALPHA: f64 = 0.2;

pub struct Sampler {
    config: Arc<ControlConfig>,
    links: HashMap<String, Link>,
}

#[derive(Default)]
struct Link {
    last: Option<Instant>,
    mean_ms: Option<f64>,
    max_ms: f64,
    samples: u64,
}

impl Link {
    /// 以 DataCenter 记录的采集时刻为准，所以只要采样周期短于设备采集周期就不会漏计。
    fn observe(&mut self, ingest: Option<Instant>) {
        let Some(at) = ingest else { return };
        if self.last == Some(at) {
            return;
        }
        if let Some(prev) = self.last {
            let dt = at.saturating_duration_since(prev).as_secs_f64() * 1e3;
            self.mean_ms = Some(self.mean_ms.map_or(dt, |m| m + LINK_EWMA_ALPHA * (dt - m)));
            self.max_ms = self.max_ms.max(dt);
            self.samples += 1;
        }
        self.last = Some(at);
    }
}

/// 读取单个映射点的结果。
enum Read {
    Value(f64),
    Missing,
    Unusable(&'static str),
}

impl Sampler {
    pub fn new(config: Arc<ControlConfig>) -> Self {
        Self {
            config,
            links: HashMap::new(),
        }
    }

    pub fn sample(&mut self, center: &DataCenter, now: Instant) -> StationState {
        let cfg = Arc::clone(&self.config);
        for device in cfg
            .grid
            .iter()
            .map(|g| &g.device)
            .chain(cfg.units.iter().map(|u| &u.device))
        {
            self.links
                .entry(device.clone())
                .or_default()
                .observe(center.last_ingest(device));
        }

        let units: Vec<_> = cfg
            .units
            .iter()
            .map(|u| sample_unit(center, u, stale(u.stale_after_ms, &cfg), now))
            .collect();
        let grid = cfg
            .grid
            .as_ref()
            .map(|g| sample_grid(center, g, stale(g.stale_after_ms, &cfg), now));

        let weights: Option<Vec<f64>> = cfg.units.iter().map(|u| u.e_rated_kwh).collect();
        let totals = totals(&units, weights.as_deref());
        let mut blockers = Vec::new();
        for u in &units {
            if !u.sign_confirmed {
                blockers.push(format!("单元 {} 的功率符号未确认", u.id));
            }
            if u.health == Health::Unbound {
                blockers.push(format!("单元 {} 点位未绑定", u.id));
            }
        }
        if let Some(g) = &grid {
            if !g.sign_confirmed {
                blockers.push("并网点功率符号未确认".into());
            }
            if !g.fresh {
                blockers.push(format!(
                    "并网点数据不可用: {}",
                    g.reason.as_deref().unwrap_or("未知")
                ));
            }
        }
        if totals.online == 0 {
            blockers.push("没有在线单元".into());
        }

        let mut links: Vec<_> = self
            .links
            .iter()
            .map(|(device, l)| LinkStat {
                device: device.clone(),
                mean_ms: l.mean_ms,
                max_ms: l.max_ms,
                samples: l.samples,
            })
            .collect();
        links.sort_by(|a, b| a.device.cmp(&b.device));

        StationState {
            config_version: cfg.version,
            rated_p_kw: cfg.units.iter().map(|u| u.p_rated_kw).sum(),
            at: SystemTime::now(),
            units,
            grid,
            totals,
            auto_permitted: blockers.is_empty(),
            auto_blockers: blockers,
            links,
            control: Default::default(),
        }
    }
}

fn stale(own: Option<u64>, cfg: &ControlConfig) -> Duration {
    Duration::from_millis(own.unwrap_or(cfg.stale_after_ms))
}

/// 设备级可用性：通讯中断、无数据、过期都视为不可用，并给出原因。
fn device_status(
    center: &DataCenter,
    device: &str,
    stale_after: Duration,
    now: Instant,
) -> Result<(), String> {
    if center
        .read(device, COMM_STATUS_ID)
        .is_some_and(|p| p.value.as_bool().unwrap_or(false))
    {
        return Err("通讯中断".into());
    }
    let Some(last) = center.last_ingest(device) else {
        return Err("尚无采集数据".into());
    };
    let age = now.saturating_duration_since(last);
    if age > stale_after {
        return Err(format!("数据过期 {}ms", age.as_millis()));
    }
    Ok(())
}

fn read(center: &DataCenter, device: &str, binding: &Binding) -> Read {
    let Some(point) = center.read_by_key(device, &binding.key) else {
        return Read::Missing;
    };
    if point.quality.is_bad() {
        return Read::Unusable("质量不可用");
    }
    match point.value.as_f64() {
        Ok(raw) if raw.is_finite() => Read::Value(binding.apply(raw)),
        _ => Read::Unusable("值不是有限数值"),
    }
}

/// 一次性读取一组映射点，收集缺失点与不可用点。
struct Batch<'a> {
    center: &'a DataCenter,
    device: &'a str,
    missing: Vec<&'a str>,
    unusable: Vec<String>,
}

impl<'a> Batch<'a> {
    fn get(&mut self, binding: &'a Option<Binding>) -> Option<f64> {
        let binding = binding.as_ref()?;
        match read(self.center, self.device, binding) {
            Read::Value(v) => Some(v),
            Read::Missing => {
                self.missing.push(&binding.key);
                None
            }
            Read::Unusable(why) => {
                self.unusable.push(format!("{}: {why}", binding.key));
                None
            }
        }
    }
}

fn sample_unit(
    center: &DataCenter,
    unit: &UnitConfig,
    stale_after: Duration,
    now: Instant,
) -> UnitState {
    let mut state = UnitState {
        id: unit.id.clone(),
        device: unit.device.clone(),
        health: Health::Online,
        reason: None,
        sign_confirmed: unit.sign_confirmed,
        running: None,
        p: None,
        q: None,
        soc: None,
        soh: None,
        off_grid: None,
        p_max_dis: None,
        p_max_chg: None,
        p_alloc: None,
        q_alloc: None,
    };
    if let Err(reason) = device_status(center, &unit.device, stale_after, now) {
        state.health = Health::Offline;
        state.reason = Some(reason);
        return state;
    }

    let pts = &unit.points;
    let mut b = Batch {
        center,
        device: &unit.device,
        missing: Vec::new(),
        unusable: Vec::new(),
    };
    state.p = b.get(&pts.p_actual);
    state.q = b.get(&pts.q_actual);
    state.soc = b.get(&pts.soc);
    state.soh = b.get(&pts.soh);
    state.p_max_dis = b.get(&pts.p_max_dis);
    state.p_max_chg = b.get(&pts.p_max_chg);
    let fault = b.get(&pts.fault);
    if let Some(gm) = &pts.grid_mode {
        match center.read_by_key(&unit.device, &gm.key) {
            None => b.missing.push(&gm.key),
            Some(p) if p.quality.is_bad() => b.unusable.push(format!("{}: 质量不可用", gm.key)),
            Some(p) => state.off_grid = p.value.as_f64().ok().and_then(|v| gm.decode(v)),
        }
    }
    state.running = b.get(&pts.run_state).map(|v| v != 0.0);

    if !b.missing.is_empty() {
        state.health = Health::Unbound;
        state.reason = Some(format!("点位缺失: {}", b.missing.join(", ")));
    } else if !b.unusable.is_empty() {
        state.health = Health::Offline;
        state.reason = Some(b.unusable.join("; "));
    } else if fault.is_some_and(|f| f != 0.0) {
        state.health = Health::Faulted;
        state.reason = Some("设备故障".into());
    }
    if state.health != Health::Online && state.health != Health::Faulted {
        // 不可信的单元不输出任何数值。
        state.p = None;
        state.q = None;
        state.soc = None;
        state.soh = None;
        state.off_grid = None;
        state.p_max_dis = None;
        state.p_max_chg = None;
        state.running = None;
    }
    state
}

fn sample_grid(
    center: &DataCenter,
    grid: &GridConfig,
    stale_after: Duration,
    now: Instant,
) -> GridState {
    let mut state = GridState {
        fresh: false,
        reason: None,
        sign_confirmed: grid.sign_confirmed,
        p: None,
        q: None,
        freq: None,
        voltage: None,
    };
    if let Err(reason) = device_status(center, &grid.device, stale_after, now) {
        state.reason = Some(reason);
        return state;
    }
    let p = Some(grid.p.clone());
    let mut b = Batch {
        center,
        device: &grid.device,
        missing: Vec::new(),
        unusable: Vec::new(),
    };
    state.p = b.get(&p);
    state.q = b.get(&grid.q);
    state.freq = b.get(&grid.freq);
    state.voltage = b.get(&grid.voltage);
    if b.missing.is_empty() && b.unusable.is_empty() {
        state.fresh = true;
    } else {
        let mut why = Vec::new();
        if !b.missing.is_empty() {
            why.push(format!("点位缺失: {}", b.missing.join(", ")));
        }
        why.extend(b.unusable);
        state.reason = Some(why.join("; "));
        state.p = None;
        state.q = None;
        state.freq = None;
        state.voltage = None;
    }
    state
}

/// 求和：任一在线单元缺值即为 `None`，避免把部分和当成全站值。
#[derive(Default)]
struct Sum {
    total: f64,
    any_missing: bool,
}

impl Sum {
    fn add(&mut self, v: Option<f64>) {
        match v {
            Some(v) => self.total += v,
            None => self.any_missing = true,
        }
    }

    fn get(&self, count: u32) -> Option<f64> {
        (count > 0 && !self.any_missing).then_some(self.total)
    }
}

/// `weights` 与 `units` 同序；为 `Some` 时 SOC 按额定能量加权，否则算术平均。
fn totals(units: &[UnitState], weights: Option<&[f64]>) -> Totals {
    let mut t = Totals {
        units: units.len() as u32,
        ..Totals::default()
    };
    let (mut p, mut q, mut dis, mut chg) = <(Sum, Sum, Sum, Sum)>::default();
    let mut soc = (0.0, 0.0);
    let mut soh = (0.0, 0.0);
    for (i, u) in units.iter().enumerate() {
        match u.health {
            Health::Online => t.online += 1,
            Health::Faulted => t.faulted += 1,
            Health::Offline => t.offline += 1,
            Health::Unbound => t.unbound += 1,
        }
        // 实测类量：在线与故障单元（数据新鲜）都计入，反映实际出力。
        if matches!(u.health, Health::Online | Health::Faulted) {
            p.add(u.p);
            q.add(u.q);
            // SOC 是平均类量：缺值的单元不参与，而不是让整体无效。
            let w = weights.map_or(1.0, |w| w[i]);
            if let Some(s) = u.soc {
                soc = (soc.0 + s * w, soc.1 + w);
            }
            if let Some(h) = u.soh {
                soh = (soh.0 + h * w, soh.1 + w);
            }
        }
        // 能力类量：只有可调度的在线单元计入。
        if u.health == Health::Online {
            dis.add(u.p_max_dis);
            chg.add(u.p_max_chg);
        }
    }
    let measured = t.online + t.faulted;
    t.p = p.get(measured);
    t.q = q.get(measured);
    t.p_max_dis = dis.get(t.online);
    t.p_max_chg = chg.get(t.online);
    if soc.1 > 0.0 {
        t.soc = Some(soc.0 / soc.1);
    }
    if soh.1 > 0.0 {
        t.soh = Some(soh.0 / soh.1);
    }
    t
}
