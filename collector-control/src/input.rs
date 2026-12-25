//! 从 DataCenter 采样并汇聚为 [`StationState`]。
//!
//! 数据可用性按设备判定：通讯状态点、最近采集时间、点位质量依次检查。过期或不可用的值
//! 一律记为 `None`，不使用旧值参与汇总。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use collector_core::center::DataCenter;
use collector_core::core::point::COMM_STATUS_ID;

use crate::config::{BatteryData, Binding, ControlConfig, GridConfig, UnitConfig};
use crate::model::{
    BmsState, GridState, Health, LinkStat, StationElec, StationState, Totals, UnitElec, UnitState,
    WorkFlags,
};

/// 滑动平均权重：越大越跟随最近的采集间隔。
const LINK_EWMA_ALPHA: f64 = 0.2;
/// 采集周期检查至少需要的采样间隔数，避免启动初期的偶然值误报。
const MIN_LINK_SAMPLES: u64 = 3;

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
            .chain(
                cfg.units
                    .iter()
                    .filter_map(|u| u.bms.as_ref()?.device.as_ref()),
            )
        {
            self.links
                .entry(device.clone())
                .or_default()
                .observe(center.last_ingest(device));
        }

        let units: Vec<_> = cfg
            .units
            .iter()
            .map(|u| sample_unit(center, u, &cfg, now))
            .collect();
        let grid = cfg
            .grid
            .as_ref()
            .map(|g| sample_grid(center, g, stale(g.stale_after_ms, &cfg), now));

        let weights: Option<Vec<f64>> = cfg.units.iter().map(|u| u.e_rated_kwh).collect();
        let mut totals = totals(&units, weights.as_deref());
        totals.elec = station_elec(&units);
        let rated: Vec<f64> = cfg.units.iter().map(|u| u.p_rated_kw).collect();
        totals.work = work_flags(&units, &rated, cfg.zero_power_pct);
        let mut blockers = Vec::new();
        for u in &units {
            if !u.sign_confirmed {
                blockers.push(format!("单元 {} 的功率符号未确认", u.id));
            }
            if u.health == Health::Unbound {
                blockers.push(format!("单元 {} 点位未绑定", u.id));
            }
        }
        for u in &cfg.units {
            let declared = u.battery_data == BatteryData::None;
            if !declared && u.points.soc.is_none() && u.bms.is_none() {
                blockers.push(format!(
                    "单元 {} 未配置 SOC 或 BMS 数据；确无电池数据时请设置 battery_data 为 none",
                    u.id
                ));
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
        // 采集周期检查：过期时长至少应为设备实际采集周期的 2 倍，否则每轮采集到达前都会被误判为过期。
        let mut checks: Vec<(&str, &str, Duration)> = Vec::new();
        if let Some(g) = &cfg.grid {
            checks.push(("并网点", &g.device, stale(g.stale_after_ms, &cfg)));
        }
        for u in &cfg.units {
            checks.push((&u.id, &u.device, stale(u.stale_after_ms, &cfg)));
            if let Some(d) = u.bms.as_ref().and_then(|b| b.device.as_deref()) {
                let st = stale(u.bms.as_ref().unwrap().stale_after_ms, &cfg);
                checks.push((&u.id, d, st));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for (who, device, stale_after) in checks {
            if !seen.insert((device, stale_after)) {
                continue;
            }
            let Some(l) = links.iter().find(|l| l.device == device) else {
                continue;
            };
            if let Some(mean) = l.mean_ms.filter(|_| l.samples >= MIN_LINK_SAMPLES)
                && (stale_after.as_millis() as f64) < 2.0 * mean
            {
                blockers.push(format!(
                    "{who} 设备 {device} 实际采集周期约 {:.0}ms，过期时长 {}ms 小于其 2 倍，会被误判为过期",
                    mean,
                    stale_after.as_millis()
                ));
            }
        }

        StationState {
            auto_permitted: blockers.is_empty(),
            auto_blockers: blockers,
            config_version: cfg.version,
            rated_p_kw: cfg.units.iter().map(|u| u.p_rated_kw).sum(),
            at: SystemTime::now(),
            units,
            grid,
            totals,
            links,
            energy: Default::default(),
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
    cfg: &ControlConfig,
    now: Instant,
) -> UnitState {
    let stale_after = stale(unit.stale_after_ms, cfg);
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
        bms: None,
        alarm_level: 0,
        alarms: Vec::new(),
        chg_blocked: false,
        dis_blocked: false,
        block_reasons: Vec::new(),
        no_battery_data: unit.battery_data == BatteryData::None,
        work_class: None,
        work_mapped: unit.points.work_state.is_some(),
        elec: UnitElec::default(),
    };
    // 直连 BMS 的数据与单元设备无关，单元离线时也照常读取，供界面查看。
    let external_bms = unit
        .bms
        .as_ref()
        .filter(|b| b.device.as_deref().is_some_and(|d| d != unit.device));
    if let Some(bms) = external_bms {
        state.bms = Some(sample_external_bms(center, bms, unit, cfg, now));
    }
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
    // 经 PCS 转发的 BMS 点与单元其余点一样：缺失算未绑定，质量不可用算离线。
    if let Some(bms) = unit.bms.as_ref().filter(|_| external_bms.is_none()) {
        let mut v = read_bms(&bms.points, |binding| b.get(binding));
        if v.all_zero() {
            v.reason = Some("BMS 数据无效（全为 0）".into());
        } else {
            v.available = true;
        }
        state.bms = Some(v);
    }
    let mut alarm_unknown = Vec::new();
    for a in &pts.alarms {
        let device = a.device(unit);
        let raw = if device == unit.device {
            match center.read_by_key(device, &a.key) {
                None => {
                    b.missing.push(&a.key);
                    continue;
                }
                Some(p) if p.quality.is_bad() => {
                    b.unusable.push(format!("{}: 质量不可用", a.key));
                    continue;
                }
                Some(p) => p.value.as_f64().ok(),
            }
        } else if device_status(center, device, stale_after, now).is_ok() {
            center
                .read_by_key(device, &a.key)
                .filter(|p| !p.quality.is_bad())
                .and_then(|p| p.value.as_f64().ok())
        } else {
            None
        };
        match raw {
            Some(raw) if a.active(raw) => {
                state.alarm_level = state.alarm_level.max(a.level);
                state.alarms.push(a.name.clone());
            }
            Some(_) => {}
            None => alarm_unknown.push(a.name.as_str()),
        }
    }
    if !alarm_unknown.is_empty() {
        tracing::debug!(unit = %unit.id, alarms = ?alarm_unknown, "告警点暂不可读");
    }

    if !b.missing.is_empty() {
        state.health = Health::Unbound;
        state.reason = Some(format!("点位缺失: {}", b.missing.join(", ")));
    } else if !b.unusable.is_empty() {
        state.health = Health::Offline;
        state.reason = Some(b.unusable.join("; "));
    } else if fault.is_some_and(|f| f != 0.0) {
        state.health = Health::Faulted;
        state.reason = Some("设备故障".into());
    } else if state.alarm_level >= 3 {
        // 3 级：禁充禁放并锁存，与设备故障同样处理，需故障复归。
        let names: Vec<_> = pts
            .alarms
            .iter()
            .filter(|a| a.level >= 3 && state.alarms.contains(&a.name))
            .map(|a| a.name.as_str())
            .collect();
        state.health = Health::Faulted;
        state.reason = Some(format!("3 级故障: {}", names.join("、")));
    }
    // 未映射可充/可放：不限制，按额定功率（能力不允许的方向为 0）。
    if pts.p_max_dis.is_none() {
        state.p_max_dis = Some(if unit.capabilities.discharge {
            unit.p_rated_kw
        } else {
            0.0
        });
    }
    if pts.p_max_chg.is_none() {
        state.p_max_chg = Some(if unit.capabilities.charge {
            unit.p_rated_kw
        } else {
            0.0
        });
    }
    if let Some(bms) = state.bms.as_ref().filter(|b| b.available) {
        // 没有单元 SOC 时用 BMS SOC；可充/可放取 PCS 与 BMS 两者中较小的。
        if state.soc.is_none() {
            state.soc = bms.soc;
        }
        let (chg, dis) = bms.p_limits();
        let min = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        state.p_max_chg = min(state.p_max_chg.map(f64::abs), chg);
        state.p_max_dis = min(state.p_max_dis, dis);
    }
    if matches!(state.health, Health::Online | Health::Faulted) {
        // 可选的展示类量：缺失或不可用只影响该量本身，不改变单元健康状态。
        let opt = |b: &Option<Binding>| {
            b.as_ref()
                .and_then(|b| match read(center, &unit.device, b) {
                    Read::Value(v) => Some(v),
                    _ => None,
                })
        };
        let (va, vb, vc) = (opt(&pts.v_a), opt(&pts.v_b), opt(&pts.v_c));
        // 线电压：映射了就直接用；否则由两相相电压推算。
        let line = |direct: &Option<Binding>, x: Option<f64>, y: Option<f64>| {
            if direct.is_some() {
                opt(direct)
            } else {
                line_voltage(x?, y?)
            }
        };
        state.elec = UnitElec {
            freq: opt(&pts.freq),
            v_ab: line(&pts.v_ab, va, vb),
            v_bc: line(&pts.v_bc, vb, vc),
            v_ca: line(&pts.v_ca, vc, va),
            i_a: opt(&pts.i_a),
            i_b: opt(&pts.i_b),
            i_c: opt(&pts.i_c),
            dc_v: opt(&pts.dc_v),
            dc_i: opt(&pts.dc_i),
            dc_p: opt(&pts.dc_p),
            q_max_cap: opt(&pts.q_max_cap).map(f64::abs),
            q_max_ind: opt(&pts.q_max_ind).map(f64::abs),
            grid_v_unbalance: opt(&pts.grid_v_unbalance),
            out_v_unbalance: opt(&pts.out_v_unbalance),
            out_i_unbalance: opt(&pts.out_i_unbalance),
            e_chg_total: opt(&pts.e_chg_total),
            e_dis_total: opt(&pts.e_dis_total),
        };
        if let Some(w) = &pts.work_state {
            state.work_class = center
                .read_by_key(&unit.device, &w.key)
                .filter(|p| !p.quality.is_bad())
                .and_then(|p| p.value.as_f64().ok())
                .and_then(|v| w.classify(v));
        }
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

fn read_bms<'a>(
    p: &'a crate::config::BmsPoints,
    mut get: impl FnMut(&'a Option<Binding>) -> Option<f64>,
) -> BmsState {
    BmsState {
        available: false,
        reason: None,
        state: get(&p.state),
        soc: get(&p.soc),
        chg_i_limit: get(&p.chg_i_limit),
        dis_i_limit: get(&p.dis_i_limit),
        chg_p_limit: get(&p.chg_p_limit),
        dis_p_limit: get(&p.dis_p_limit),
        chg_energy: get(&p.chg_energy),
        dis_energy: get(&p.dis_energy),
        v_total: get(&p.v_total),
        i_total: get(&p.i_total),
        cell_soc_max: get(&p.cell_soc_max),
        cell_soc_min: get(&p.cell_soc_min),
        cell_v_max: get(&p.cell_v_max),
        cell_v_min: get(&p.cell_v_min),
        cell_t_max: get(&p.cell_t_max),
        cell_t_min: get(&p.cell_t_min),
    }
}

/// 直连 BMS：设备不可用或任一映射点缺失/不可用时整体不可用，不使用部分数据。
fn sample_external_bms(
    center: &DataCenter,
    bms: &crate::config::BmsConfig,
    unit: &UnitConfig,
    cfg: &ControlConfig,
    now: Instant,
) -> BmsState {
    let device = bms.device(unit);
    if let Err(reason) = device_status(center, device, stale(bms.stale_after_ms, cfg), now) {
        return BmsState {
            reason: Some(reason),
            ..BmsState::default()
        };
    }
    let mut b = Batch {
        center,
        device,
        missing: Vec::new(),
        unusable: Vec::new(),
    };
    let mut v = read_bms(&bms.points, |binding| b.get(binding));
    if b.missing.is_empty() && b.unusable.is_empty() {
        if v.all_zero() {
            v.reason = Some("BMS 数据无效（全为 0）".into());
        } else {
            v.available = true;
        }
        v
    } else {
        let mut why = Vec::new();
        if !b.missing.is_empty() {
            why.push(format!("点位缺失: {}", b.missing.join(", ")));
        }
        why.extend(b.unusable);
        BmsState {
            reason: Some(why.join("; ")),
            ..BmsState::default()
        }
    }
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

/// 由两相相电压幅值推算线电压，假设两相相角互差 120°：`√(x² + y² + x·y)`。
/// 三相平衡时为 √3 × 相电压；幅值不平衡而相角正常时仍准确。
pub fn line_voltage(x: f64, y: f64) -> Option<f64> {
    (x >= 0.0 && y >= 0.0).then(|| (x * x + y * y + x * y).sqrt())
}

/// 单元工作状态：故障优先；否则按 `work_state` 分类，运行中再按实测有功区分充、放、零功率。
/// 没有配置 `work_state` 时用运行状态点（运行/停机）推断；配置了但原始值未列出时为 None。
pub fn unit_work(u: &UnitState, rated_kw: f64, zero_pct: f64) -> Option<crate::model::UnitWork> {
    use crate::config::WorkClass;
    use crate::model::UnitWork;
    if u.health == Health::Faulted || u.work_class == Some(WorkClass::Fault) {
        return Some(UnitWork::Fault);
    }
    if u.health != Health::Online {
        return None;
    }
    let class = if u.work_mapped {
        u.work_class?
    } else {
        match u.running? {
            true => WorkClass::Running,
            false => WorkClass::Stopped,
        }
    };
    Some(match class {
        WorkClass::Stopped => UnitWork::Stopped,
        WorkClass::Standby => UnitWork::Standby,
        WorkClass::Fault => UnitWork::Fault,
        WorkClass::Running => {
            let th = rated_kw * zero_pct / 100.0;
            match u.p {
                Some(p) if p > th => UnitWork::Discharging,
                Some(p) if p < -th => UnitWork::Charging,
                Some(_) => UnitWork::ZeroPower,
                None => return None,
            }
        }
    })
}

/// 2001–2006：统计在线与故障单元，“存在即为 1”；零功率 = 没有任何单元在充放电。
/// 没有任何单元能给出工作状态时为 None。
fn work_flags(units: &[UnitState], rated: &[f64], zero_pct: f64) -> Option<WorkFlags> {
    use crate::model::UnitWork::*;
    let works: Vec<_> = units
        .iter()
        .zip(rated)
        .filter_map(|(u, r)| unit_work(u, *r, zero_pct))
        .collect();
    if works.is_empty() {
        return None;
    }
    let has = |w| works.contains(&w);
    Some(WorkFlags {
        stopped: has(Stopped),
        standby: has(Standby),
        charging: has(Charging),
        discharging: has(Discharging),
        fault: has(Fault),
        zero_power: !has(Charging) && !has(Discharging),
    })
}

/// 站电气量：在线与故障单元参与；频率/线电压平均、电流/直流电流/直流功率求和、
/// 直流电压中位数、不平衡度取最大；无功能力只统计在线单元并求和。
fn station_elec(units: &[UnitState]) -> StationElec {
    let measured: Vec<&UnitElec> = units
        .iter()
        .filter(|u| matches!(u.health, Health::Online | Health::Faulted))
        .map(|u| &u.elec)
        .collect();
    let online: Vec<&UnitElec> = units
        .iter()
        .filter(|u| u.health == Health::Online)
        .map(|u| &u.elec)
        .collect();
    let vals = |set: &[&UnitElec], f: fn(&UnitElec) -> Option<f64>| -> Vec<f64> {
        set.iter().filter_map(|e| f(e)).collect()
    };
    let avg = |f: fn(&UnitElec) -> Option<f64>| {
        let v = vals(&measured, f);
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    };
    let max = |f: fn(&UnitElec) -> Option<f64>| vals(&measured, f).into_iter().reduce(f64::max);
    // 求和：每个被统计的单元都提供才有效。
    let sum = |set: &[&UnitElec], f: fn(&UnitElec) -> Option<f64>| {
        let v = vals(set, f);
        (!set.is_empty() && v.len() == set.len()).then(|| v.iter().sum())
    };
    let median = |f: fn(&UnitElec) -> Option<f64>| {
        let mut v = vals(&measured, f);
        if v.is_empty() {
            return None;
        }
        v.sort_by(f64::total_cmp);
        let n = v.len();
        Some(if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        })
    };
    StationElec {
        freq: avg(|e| e.freq),
        v_ab: avg(|e| e.v_ab),
        v_bc: avg(|e| e.v_bc),
        v_ca: avg(|e| e.v_ca),
        i_a: sum(&measured, |e| e.i_a),
        i_b: sum(&measured, |e| e.i_b),
        i_c: sum(&measured, |e| e.i_c),
        dc_v: median(|e| e.dc_v),
        dc_i: sum(&measured, |e| e.dc_i),
        dc_p: sum(&measured, |e| e.dc_p),
        q_max_cap: sum(&online, |e| e.q_max_cap),
        q_max_ind: sum(&online, |e| e.q_max_ind),
        grid_v_unbalance: max(|e| e.grid_v_unbalance),
        out_v_unbalance: max(|e| e.out_v_unbalance),
        out_i_unbalance: max(|e| e.out_i_unbalance),
    }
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
