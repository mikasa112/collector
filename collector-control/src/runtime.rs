//! 控制运行时。
//!
//! 结构分两层：
//! - **监督层**（`start` 返回的任务）：持有跨实例不变的部分——状态通道、规划数据、存储、
//!   事件与参数写库任务。对外的 [`ControlHandle`] 只引用这一层，所以 EMU 重启后句柄、
//!   准入策略仍然有效。
//! - **实例**（[`Instance`]）：一份配置对应一个实例，独占控制器、采样器与 `emu` 下行通道。
//!   每周期：采样 → 处理写入 → 控制器一步 → 下发 → 发布 → 记录事件。
//!
//! EMU 重启（5004）：先加载并校验新配置，失败则拒绝、原实例继续运行；成功则原实例清零并
//! 确认（不停机）、释放下行通道，再用新配置建立新实例。
//!
//! 写库都不在控制循环里做：参数与事件经通道交给独立任务，磁盘慢不会拖慢控制周期。

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use collector_core::center::DataCenter;
use collector_core::command::AdmissionPolicy;
use collector_core::core::point::{DataPoint, DownDataPoint};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::command::{
    EmuAdmission, Write, WritePoint, check_auto_permitted, check_grid_meter, check_state,
    check_value,
};
use crate::config::{ConfigError, ControlConfig, EMU_DEVICE_ID, ExitAction};
use crate::controller::{Controller, Dispatch, DispatchResult};
use crate::emu::{EmuTable, MonitorPoint};
use crate::events::{Draft, Event, EventKind, Level};
use crate::input::Sampler;
use crate::model::{CmdStatus, Health, StationState, cmd_error};
use crate::schedule::{PlanCurve, Tariff};
use crate::store::{EventQuery, Persisted, Store, StoreError};

/// `emu` 下行队列长度。写入在每个周期全部取出执行，这只是突发缓冲。
const EMU_QUEUE: usize = 64;
/// 事件写库队列长度；满时丢弃并计数。
const EVENT_QUEUE: usize = 1024;

/// 重新加载控制配置。由应用提供（通常是重新读取配置文件）。
pub type Reload = Arc<dyn Fn() -> Result<ControlConfig, ConfigError> + Send + Sync>;

/// 规划数据（电价表 + 计划曲线），整体替换。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScheduleData {
    pub tariff: Tariff,
    pub curves: Vec<PlanCurve>,
}

#[derive(Debug, thiserror::Error)]
pub enum ScheduleError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn load_f64(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Relaxed))
}

fn rated_of(cfg: &ControlConfig) -> f64 {
    cfg.units.iter().map(|u| u.p_rated_kw).sum()
}

/// 电价表与计划曲线的管理：校验 → 写库 → 推送给运行时，立即生效。
///
/// 写操作串行执行（互斥锁），避免两个并发修改基于同一份旧数据各自覆盖。
#[derive(Clone)]
pub struct ScheduleService {
    store: Store,
    tx: Arc<watch::Sender<Arc<ScheduleData>>>,
    lock: Arc<Mutex<()>>,
    /// 全站额定有功，EMU 重启换配置后会变化。
    rated_kw: Arc<AtomicU64>,
}

impl ScheduleService {
    pub fn current(&self) -> Arc<ScheduleData> {
        self.tx.borrow().clone()
    }

    pub async fn set_tariff(
        &self,
        mut tariff: Tariff,
        by: Option<&str>,
    ) -> Result<(), ScheduleError> {
        tariff.validate().map_err(ScheduleError::Invalid)?;
        let _g = self.lock.lock().await;
        self.store.save_tariff(&tariff, by).await?;
        self.publish(|d| d.tariff = tariff);
        Ok(())
    }

    /// 新建（`id == 0`）或更新曲线。同一天同一优先级有多条启用曲线时拒绝。返回曲线 id。
    pub async fn save_curve(
        &self,
        mut curve: PlanCurve,
        by: Option<&str>,
    ) -> Result<u32, ScheduleError> {
        curve
            .validate(load_f64(&self.rated_kw))
            .map_err(ScheduleError::Invalid)?;
        let _g = self.lock.lock().await;
        let mut next = self.current().curves.clone();
        if curve.id != 0 && !next.iter().any(|c| c.id == curve.id) {
            return Err(StoreError::NotFound(curve.id).into());
        }
        // 冲突检查用一个临时 id 代表新曲线。
        let probe_id = if curve.id == 0 { u32::MAX } else { curve.id };
        next.retain(|c| c.id != curve.id);
        next.push(PlanCurve {
            id: probe_id,
            ..curve.clone()
        });
        if let Some((a, b, when)) = crate::schedule::conflicts(&next).into_iter().next() {
            let name = |id: u32| {
                next.iter()
                    .find(|c| c.id == id)
                    .map_or_else(|| id.to_string(), |c| c.name.clone())
            };
            return Err(ScheduleError::Invalid(format!(
                "曲线“{}”与“{}”在 {when} 同时生效",
                name(a),
                name(b)
            )));
        }
        let id = self.store.save_curve(&curve, by).await?;
        curve.id = id;
        self.publish(|d| {
            d.curves.retain(|c| c.id != id);
            d.curves.push(curve);
            d.curves.sort_by_key(|c| c.id);
        });
        Ok(id)
    }

    pub async fn delete_curve(&self, id: u32) -> Result<(), ScheduleError> {
        let _g = self.lock.lock().await;
        self.store.delete_curve(id).await?;
        self.publish(|d| d.curves.retain(|c| c.id != id));
        Ok(())
    }

    fn publish(&self, f: impl FnOnce(&mut ScheduleData)) {
        let mut next = (*self.current()).clone();
        f(&mut next);
        self.tx.send_replace(Arc::new(next));
    }
}

#[derive(Clone)]
pub struct ControlHandle {
    monitor_points: watch::Receiver<Arc<Vec<MonitorPoint>>>,
    state: watch::Receiver<Arc<StationState>>,
    schedule: ScheduleService,
    store: Store,
    event_drops: Arc<AtomicU64>,
}

impl ControlHandle {
    /// 当前 EMU 实例的只读点位目录，随成功重启更新。
    pub fn monitor_points(&self) -> Arc<Vec<MonitorPoint>> {
        self.monitor_points.borrow().clone()
    }

    /// 最近一次周期得到的站状态。
    pub fn state(&self) -> Arc<StationState> {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<StationState>> {
        self.state.clone()
    }

    /// `emu` 写入的准入策略。安装到 `CommandService` 后，外部写入才会被接受。
    /// 跨 EMU 重启有效。
    pub fn admission(&self) -> Arc<dyn AdmissionPolicy> {
        Arc::new(EmuAdmission::new(self.state.clone()))
    }

    pub fn schedule(&self) -> &ScheduleService {
        &self.schedule
    }

    pub async fn events(&self, q: &EventQuery) -> Result<Vec<Event>, StoreError> {
        self.store.list_events(q).await
    }

    /// 因写库队列满而丢弃的事件数（自启动以来）。
    pub fn dropped_events(&self) -> u64 {
        self.event_drops.load(Ordering::Relaxed)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("注册 `emu` 下行通道失败: {0}")]
    Downlink(String),
    #[error("读取控制数据失败: {0}")]
    Store(#[from] StoreError),
}

/// 跨实例不变的部分。
struct Shared {
    monitor_tx: watch::Sender<Arc<Vec<MonitorPoint>>>,
    center: &'static DataCenter,
    store: Store,
    known: Arc<HashSet<String>>,
    state_tx: watch::Sender<Arc<StationState>>,
    schedule_rx: watch::Receiver<Arc<ScheduleData>>,
    rated_kw: Arc<AtomicU64>,
    persist_tx: watch::Sender<Persisted>,
    events_tx: mpsc::Sender<(String, Draft)>,
    event_drops: Arc<AtomicU64>,
    retention: Arc<AtomicU32>,
    reload: Option<Reload>,
    /// 命令编号跨实例连续，重启后不从 1 重新计数。
    next_cmd: AtomicU32,
}

impl Shared {
    fn emit(&self, d: Draft) {
        let at = chrono::Local::now()
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();
        if self.events_tx.try_send((at, d)).is_err() {
            let n = self.event_drops.fetch_add(1, Ordering::Relaxed) + 1;
            tracing::warn!(dropped = n, "事件写库队列已满，丢弃事件");
        }
    }

    fn next_cmd(&self) -> u32 {
        self.next_cmd
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }
}

/// 实例退出原因。
enum Exit {
    Shutdown,
    Restart(Box<ControlConfig>),
}

/// 一份配置对应的控制实例。
struct Instance {
    config: Arc<ControlConfig>,
    table: EmuTable,
    sampler: Sampler,
    controller: Controller,
    rx: mpsc::Receiver<Vec<DownDataPoint>>,
    down_tx: mpsc::Sender<Vec<DownDataPoint>>,
    schedule: watch::Receiver<Arc<ScheduleData>>,
    prev: Option<StationState>,
    restart: Option<ControlConfig>,
    energy: crate::energy::Energy,
    /// 站内是否有单元映射了电量计数器。
    has_counters: bool,
    /// 电量最近一次保存的时间与当时的日期。
    energy_saved: Option<(Instant, Option<chrono::NaiveDate>)>,
}

/// 电量正常情况下的最小保存间隔；跨日立即保存。
const ENERGY_SAVE_INTERVAL: Duration = Duration::from_secs(60);

impl Instance {
    /// 建立实例：恢复参数、注册 `emu` 下行通道，返回初始状态（尚未发布）。
    async fn create(
        config: ControlConfig,
        shared: &Shared,
    ) -> Result<(Self, StationState), StartError> {
        let config = Arc::new(config);
        let mut controller = Controller::new(Arc::clone(&config));
        if let Some(p) = shared.store.load_params().await? {
            controller.restore(&p);
            if p.estop_active {
                tracing::warn!("恢复急停锁存：需要故障复归后才能运行");
            }
        }
        let mut energy = shared.store.load_energy().await?.unwrap_or_default();
        let ids: Vec<&str> = config.units.iter().map(|u| u.id.as_str()).collect();
        energy.retain_units(&ids);
        let has_counters = config
            .units
            .iter()
            .any(|u| u.points.e_chg_total.is_some() || u.points.e_dis_total.is_some());
        let mut schedule = shared.schedule_rx.clone();
        let s = schedule.borrow_and_update().clone();
        controller.set_schedule(s.tariff.clone(), s.curves.clone());

        let (down_tx, rx) = mpsc::channel(EMU_QUEUE);
        shared
            .center
            .attach_downlink(EMU_DEVICE_ID, down_tx.clone())
            .map_err(|e| StartError::Downlink(e.to_string()))?;

        controller.set_ready(true);
        let mut sampler = Sampler::new(Arc::clone(&config));
        let table = EmuTable::new(&config);
        // 启动时只发布状态，不下发：第一个周期才开始控制。
        let mut initial = sampler.sample(shared.center, Instant::now());
        initial.control = controller.state().clone();
        initial.energy = energy.totals(has_counters);
        shared.center.ingest(EMU_DEVICE_ID, table.render(&initial));
        shared
            .rated_kw
            .store(rated_of(&config).to_bits(), Ordering::Relaxed);
        shared
            .retention
            .store(config.event_retention, Ordering::Relaxed);
        Ok((
            Self {
                config,
                table,
                sampler,
                controller,
                rx,
                down_tx,
                schedule,
                prev: Some(initial.clone()),
                restart: None,
                energy,
                has_counters,
                energy_saved: None,
            },
            initial,
        ))
    }

    async fn run(&mut self, shared: &Shared, token: &CancellationToken) -> Exit {
        let mut tick = interval(Duration::from_millis(self.config.sample_interval_ms));
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        tick.tick().await; // 首个 tick 立即返回
        loop {
            tokio::select! {
                _ = token.cancelled() => return Exit::Shutdown,
                _ = tick.tick() => {}
            }
            self.cycle(shared, Instant::now());
            if let Some(cfg) = self.restart.take() {
                return Exit::Restart(Box::new(cfg));
            }
        }
    }

    /// 一个控制周期。
    fn cycle(&mut self, shared: &Shared, now: Instant) {
        if self.schedule.has_changed().unwrap_or(false) {
            let s = self.schedule.borrow_and_update().clone();
            self.controller
                .set_schedule(s.tariff.clone(), s.curves.clone());
        }
        self.controller
            .set_wall_clock(chrono::Local::now().naive_local());
        let mut station = self.sampler.sample(shared.center, now);
        // 写入按当前状态再检查一次后执行（准入时的状态可能已经过时）。
        station.control = self.controller.state().clone();
        while let Ok(batch) = self.rx.try_recv() {
            for point in batch {
                self.apply(shared, point, &station, now);
                station.control = self.controller.state().clone();
            }
        }
        let actions = self.controller.step(&mut station, now);
        self.dispatch(shared, actions);
        // 值相同时 send_if_modified 不唤醒写库任务。
        let snapshot = self.controller.persisted();
        shared.persist_tx.send_if_modified(|p| {
            let changed = *p != snapshot;
            if changed {
                *p = snapshot;
            }
            changed
        });
        station.control.heartbeat = self.controller.bump_heartbeat();
        if self.has_counters {
            let today = chrono::Local::now().date_naive();
            if self.energy.update(&station, today) {
                let due = match self.energy_saved {
                    None => true,
                    Some((at, day)) => {
                        day != self.energy.day
                            || now.saturating_duration_since(at) >= ENERGY_SAVE_INTERVAL
                    }
                };
                if due {
                    self.save_energy(shared, now);
                }
            }
            station.energy = self.energy.totals(true);
        }
        if let Some(prev) = &self.prev {
            for d in crate::events::diff(prev, &station) {
                shared.emit(d);
            }
        }
        shared
            .center
            .ingest(EMU_DEVICE_ID, self.table.render(&station));
        let station = Arc::new(station);
        shared.state_tx.send_replace(Arc::clone(&station));
        self.prev = Some((*station).clone());
    }

    fn apply(
        &mut self,
        shared: &Shared,
        point: DownDataPoint,
        station: &StationState,
        now: Instant,
    ) {
        let Some(wp) = WritePoint::resolve(&point.point) else {
            tracing::warn!(point = ?point.point, "emu 收到未知写入点，忽略");
            return;
        };
        let Ok(value) = point.value.as_f64() else {
            tracing::warn!(point = wp.key(), "emu 写入值不是数值，忽略");
            return;
        };
        let id = shared.next_cmd();
        let check = check_value(wp, value, station)
            .and_then(|_| check_grid_meter(wp, value, station))
            .and_then(|_| check_auto_permitted(wp, value, station))
            .and_then(|_| check_state(wp, station))
            .and_then(|_| wp.unsupported_reason().map_or(Ok(()), |r| Err(r.into())));
        if let Err(why) = check {
            tracing::warn!(point = wp.key(), value, %why, "emu 写入在执行前被拒绝");
            self.controller.reject(id, wp, cmd_error::STATE, now);
            shared.emit(Draft::new(
                EventKind::Command,
                Level::Warn,
                format!("命令 #{id} {} = {value} 执行前被拒绝：{why}", wp.key()),
            ));
            return;
        }
        if wp == WritePoint::Restart {
            self.request_restart(shared, id, now);
            return;
        }
        tracing::info!(point = wp.key(), value, "emu 写入");
        shared.emit(Draft::new(
            EventKind::Command,
            Level::Info,
            format!("命令 #{id} {} = {value}", wp.key()),
        ));
        self.controller
            .apply_write(id, Write { point: wp, value }, now);
    }

    /// EMU 重启：先加载并校验新配置，通过后才在本周期结束时退出实例。
    fn request_restart(&mut self, shared: &Shared, id: u32, now: Instant) {
        let loaded = match &shared.reload {
            None => Err("应用未提供配置重载".to_string()),
            Some(reload) => reload()
                .and_then(|cfg| cfg.validate(&shared.known).map(|_| cfg))
                .map_err(|e| e.to_string()),
        };
        match loaded {
            Ok(cfg) => {
                shared.emit(Draft::new(
                    EventKind::System,
                    Level::Warn,
                    format!(
                        "命令 #{id} EMU 重启：配置版本 {} → {}",
                        self.config.version, cfg.version
                    ),
                ));
                self.controller
                    .seed_command(id, WritePoint::Restart, CmdStatus::Executing);
                self.restart = Some(cfg);
            }
            Err(why) => {
                tracing::error!(%why, "EMU 重启被拒绝：新配置无效");
                self.controller
                    .reject(id, WritePoint::Restart, cmd_error::CONFIG_INVALID, now);
                shared.emit(Draft::new(
                    EventKind::System,
                    Level::Alarm,
                    format!("命令 #{id} EMU 重启被拒绝，原控制层继续运行：{why}"),
                ));
            }
        }
    }

    fn dispatch(&mut self, shared: &Shared, actions: Vec<(usize, Dispatch)>) {
        for (unit, d) in actions {
            let result = match shared.center.try_dispatch(&d.device, d.points) {
                Ok(()) => DispatchResult::Queued,
                Err(e) => {
                    tracing::warn!(device = %d.device, error = %e, "下发失败");
                    DispatchResult::Failed
                }
            };
            self.controller.on_dispatch(unit, result);
        }
    }

    /// 停止实例：清零并等待确认；`stop` 时再停机。最后保存参数、释放下行通道。
    /// 后台保存电量，不阻塞控制周期。
    fn save_energy(&mut self, shared: &Shared, now: Instant) {
        self.energy_saved = Some((now, self.energy.day));
        let store = shared.store.clone();
        let e = self.energy.clone();
        tokio::spawn(async move {
            if let Err(e) = store.save_energy(&e).await {
                tracing::error!(error = %e, "保存站电量失败");
            }
        });
    }

    async fn stop(mut self, shared: &Shared, stop: bool) -> Controller {
        if self.has_counters
            && let Err(e) = shared.store.save_energy(&self.energy).await
        {
            tracing::error!(error = %e, "停止时保存站电量失败");
        }
        self.controller.set_ready(false);
        let station = self.sampler.sample(shared.center, Instant::now());
        let zero = self.controller.shutdown_actions(&station, false);
        self.dispatch(shared, zero);

        let period = Duration::from_millis(self.config.sample_interval_ms);
        let tol = self.config.confirm_tolerance_kw;
        let deadline = Instant::now() + Duration::from_millis(self.config.confirm_timeout_ms);
        loop {
            let s = self.sampler.sample(shared.center, Instant::now());
            let settled = s.units.iter().all(|u| {
                !matches!(u.health, Health::Online | Health::Faulted)
                    || u.p.is_none_or(|p| p.abs() <= tol)
            });
            if settled {
                break;
            }
            if Instant::now() >= deadline {
                tracing::warn!("停止时清零未在确认超时内完成");
                shared.emit(Draft::new(
                    EventKind::System,
                    Level::Warn,
                    "停止控制层时清零未在确认超时内完成",
                ));
                break;
            }
            tokio::time::sleep(period).await;
        }
        if stop {
            let s = self.sampler.sample(shared.center, Instant::now());
            let actions = self.controller.shutdown_actions(&s, true);
            self.dispatch(shared, actions);
        }
        let mut s = self.sampler.sample(shared.center, Instant::now());
        s.control = self.controller.state().clone();
        shared.state_tx.send_replace(Arc::new(s));
        // 让读取方看到控制层已停止，而不是继续读到最后一次的“正常”值。
        shared
            .center
            .ingest(EMU_DEVICE_ID, vec![DataPoint::comm_status(true)]);
        if let Err(e) = shared.store.save_params(&self.controller.persisted()).await {
            tracing::error!(error = %e, "停止时保存控制参数失败");
        }
        shared
            .center
            .detach_owned_downlink(EMU_DEVICE_ID, &self.down_tx);
        self.controller
    }
}

/// 参数写库任务：快照变化即写入。写失败只记日志并在下次变化时重试，不影响控制。
async fn persist_loop(store: Store, mut rx: watch::Receiver<Persisted>) {
    while rx.changed().await.is_ok() {
        let p = rx.borrow_and_update().clone();
        if let Err(e) = store.save_params(&p).await {
            tracing::error!(error = %e, "保存控制参数失败");
        }
    }
}

/// 事件写库任务：攒批写入，减少事务次数。
async fn event_loop(store: Store, mut rx: mpsc::Receiver<(String, Draft)>, keep: Arc<AtomicU32>) {
    let mut batch = Vec::with_capacity(64);
    while rx.recv_many(&mut batch, 64).await > 0 {
        if let Err(e) = store
            .append_events(&batch, keep.load(Ordering::Relaxed))
            .await
        {
            tracing::error!(error = %e, n = batch.len(), "写入控制事件失败");
        }
        batch.clear();
    }
}

/// 校验配置、读取持久化数据、注册 `emu` 下行通道、立即发布一次状态，并返回交给
/// `ShutdownManager::spawn` 的运行任务。
///
/// 首次发布在返回前完成，调用方随后启动的北向服务因此一定能看到 `emu` 设备。
/// 准入策略需要调用方通过 [`ControlHandle::admission`] 自行安装；安装前 `CommandService`
/// 的默认状态会拒绝写入，所以不会有未经准入的写入到达运行时。
///
/// `reload` 用于 EMU 重启（5004）重新读取配置；为 `None` 时重启命令被拒绝。
pub async fn start(
    config: ControlConfig,
    known_devices: &HashSet<String>,
    center: &'static DataCenter,
    store: Store,
    token: CancellationToken,
    reload: Option<Reload>,
) -> Result<(ControlHandle, impl Future<Output = ()> + Send + 'static), StartError> {
    config.validate(known_devices)?;
    let schedule = ScheduleData {
        tariff: store.load_tariff().await?,
        curves: store.load_curves().await?,
    };
    let (schedule_tx, schedule_rx) = watch::channel(Arc::new(schedule));
    let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
    let rated_kw = Arc::new(AtomicU64::new(rated_of(&config).to_bits()));
    let retention = Arc::new(AtomicU32::new(config.event_retention));
    let event_drops = Arc::new(AtomicU64::new(0));
    let (persist_tx, persist_rx) = watch::channel(Persisted::default());
    // 状态通道先用占位，实例建立后立即替换为初始状态。
    let (state_tx, state_rx) = watch::channel(Arc::new(StationState::placeholder()));
    let (monitor_tx, monitor_points) = watch::channel(Arc::new(Vec::new()));
    let shared = Shared {
        monitor_tx,
        center,
        store: store.clone(),
        known: Arc::new(known_devices.clone()),
        state_tx,
        schedule_rx,
        rated_kw: Arc::clone(&rated_kw),
        persist_tx,
        events_tx,
        event_drops: Arc::clone(&event_drops),
        retention: Arc::clone(&retention),
        reload,
        next_cmd: AtomicU32::new(0),
    };
    let version = config.version;
    let (first, initial) = Instance::create(config, &shared).await?;
    shared.persist_tx.send_replace(first.controller.persisted());
    shared.state_tx.send_replace(Arc::new(initial));

    shared
        .monitor_tx
        .send_replace(Arc::new(first.table.monitor_points()));
    let handle = ControlHandle {
        monitor_points,
        state: state_rx,
        schedule: ScheduleService {
            store: store.clone(),
            tx: Arc::new(schedule_tx),
            lock: Arc::new(Mutex::new(())),
            rated_kw,
        },
        store: store.clone(),
        event_drops,
    };

    let task = async move {
        let events = tokio::spawn(event_loop(store.clone(), events_rx, retention));
        let persist = tokio::spawn(persist_loop(store.clone(), persist_rx));
        shared.emit(Draft::new(
            EventKind::System,
            Level::Info,
            format!("站级控制启动，配置版本 {version}"),
        ));
        for d in crate::events::no_battery_data(&first.config) {
            shared.emit(d);
        }
        tracing::info!(version, "站级控制已启动");
        let mut inst = first;
        loop {
            match inst.run(&shared, &token).await {
                Exit::Shutdown => {
                    let stop = inst.config.exit_action == ExitAction::Stop;
                    inst.stop(&shared, stop).await;
                    shared.emit(Draft::new(EventKind::System, Level::Info, "站级控制停止"));
                    break;
                }
                Exit::Restart(cfg) => {
                    // 重启不停机：清零确认后切换配置，PCS 保持运行。
                    let old = inst.config.clone();
                    let prev = inst.stop(&shared, false).await;
                    match Instance::create(*cfg, &shared).await {
                        Ok((mut next, initial)) => {
                            let id = prev.state().cmd_last_id;
                            next.controller.seed_command(
                                id,
                                WritePoint::Restart,
                                CmdStatus::Confirmed,
                            );
                            let mut initial = initial;
                            initial.control = next.controller.state().clone();
                            next.prev = Some(initial.clone());
                            shared.state_tx.send_replace(Arc::new(initial));
                            shared.emit(Draft::new(
                                EventKind::System,
                                Level::Info,
                                format!("EMU 重启完成，配置版本 {}", next.config.version),
                            ));
                            for d in crate::events::no_battery_data(&next.config) {
                                shared.emit(d);
                            }
                            shared
                                .monitor_tx
                                .send_replace(Arc::new(next.table.monitor_points()));
                            inst = next;
                        }
                        Err(e) => {
                            // 新配置已校验过，到这里只可能是存储或下行通道出错：退回原配置。
                            tracing::error!(error = %e, "EMU 重启失败，恢复原配置");
                            shared.emit(Draft::new(
                                EventKind::System,
                                Level::Alarm,
                                format!("EMU 重启失败，恢复原配置：{e}"),
                            ));
                            match Instance::create((*old).clone(), &shared).await {
                                Ok((next, initial)) => {
                                    shared.state_tx.send_replace(Arc::new(initial));
                                    shared
                                        .monitor_tx
                                        .send_replace(Arc::new(next.table.monitor_points()));
                                    inst = next;
                                }
                                Err(e) => {
                                    tracing::error!(error = %e, "恢复原配置失败，站级控制停止");
                                    // 实例已不存在，不再对外提供旧目录。
                                    shared.monitor_tx.send_replace(Arc::new(Vec::new()));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        drop(shared);
        let _ = events.await;
        let _ = persist.await;
        tracing::info!("站级控制已停止");
    };
    Ok((handle, task))
}
