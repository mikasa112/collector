//! 控制运行时：周期采样 → 处理写入 → 控制器一步 → 下发 → 发布 `emu` 状态。
//!
//! 运行时独占控制器和采样状态。对外只提供 [`ControlHandle`]：最新状态的只读视图、
//! 准入策略，以及电价表与计划曲线的管理。
//!
//! 持久化不在控制循环里做：参数变化时把快照送进 watch 通道，由单独的任务写库，
//! 磁盘慢不会拖慢控制周期。

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_core::center::DataCenter;
use collector_core::command::AdmissionPolicy;
use collector_core::core::point::{DataPoint, DownDataPoint};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::command::{EmuAdmission, Write, WritePoint, check_state, check_value};
use crate::config::{ConfigError, ControlConfig, EMU_DEVICE_ID, ExitAction};
use crate::controller::{Controller, Dispatch, DispatchResult};
use crate::emu::EmuTable;
use crate::input::Sampler;
use crate::model::{Health, StationState};
use crate::schedule::{PlanCurve, Tariff};
use crate::store::{Persisted, Store, StoreError};

/// `emu` 下行队列长度。写入在每个周期全部取出执行，这只是突发缓冲。
const EMU_QUEUE: usize = 64;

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

/// 电价表与计划曲线的管理：校验 → 写库 → 推送给运行时，立即生效。
///
/// 写操作串行执行（互斥锁），避免两个并发修改基于同一份旧数据各自覆盖。
#[derive(Clone)]
pub struct ScheduleService {
    store: Store,
    tx: Arc<watch::Sender<Arc<ScheduleData>>>,
    lock: Arc<Mutex<()>>,
    rated_kw: f64,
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
            .validate(self.rated_kw)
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
    state: watch::Receiver<Arc<StationState>>,
    schedule: ScheduleService,
}

impl ControlHandle {
    /// 最近一次周期得到的站状态。
    pub fn state(&self) -> Arc<StationState> {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<StationState>> {
        self.state.clone()
    }

    /// `emu` 写入的准入策略。安装到 `CommandService` 后，外部写入才会被接受。
    pub fn admission(&self) -> Arc<dyn AdmissionPolicy> {
        Arc::new(EmuAdmission::new(self.state.clone()))
    }

    pub fn schedule(&self) -> &ScheduleService {
        &self.schedule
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

struct Runtime {
    config: Arc<ControlConfig>,
    center: &'static DataCenter,
    table: EmuTable,
    sampler: Sampler,
    controller: Controller,
    rx: mpsc::Receiver<Vec<DownDataPoint>>,
    tx: watch::Sender<Arc<StationState>>,
    schedule: watch::Receiver<Arc<ScheduleData>>,
    persist: watch::Sender<Persisted>,
    next_cmd: u32,
}

impl Runtime {
    /// 一个控制周期。
    fn cycle(&mut self, now: Instant) {
        if self.schedule.has_changed().unwrap_or(false) {
            let s = self.schedule.borrow_and_update().clone();
            self.controller
                .set_schedule(s.tariff.clone(), s.curves.clone());
        }
        self.controller
            .set_wall_clock(chrono::Local::now().naive_local());
        let mut station = self.sampler.sample(self.center, now);
        // 写入按当前状态再检查一次后执行（准入时的状态可能已经过时）。
        station.control = self.controller.state().clone();
        while let Ok(batch) = self.rx.try_recv() {
            for point in batch {
                self.apply(point, &station, now);
                station.control = self.controller.state().clone();
            }
        }
        let actions = self.controller.step(&mut station, now);
        self.dispatch(actions);
        // 值相同时 send_if_modified 不唤醒写库任务。
        let snapshot = self.controller.persisted();
        self.persist.send_if_modified(|p| {
            let changed = *p != snapshot;
            if changed {
                *p = snapshot;
            }
            changed
        });
        self.publish(station);
    }

    fn apply(&mut self, point: DownDataPoint, station: &StationState, now: Instant) {
        let Some(wp) = WritePoint::resolve(&point.point) else {
            tracing::warn!(point = ?point.point, "emu 收到未知写入点，忽略");
            return;
        };
        let Ok(value) = point.value.as_f64() else {
            tracing::warn!(point = wp.key(), "emu 写入值不是数值，忽略");
            return;
        };
        let check = check_value(wp, value, station)
            .and_then(|_| check_state(wp, station))
            .and_then(|_| wp.unsupported_reason().map_or(Ok(()), |r| Err(r.into())));
        self.next_cmd = self.next_cmd.wrapping_add(1);
        if let Err(why) = check {
            tracing::warn!(point = wp.key(), value, %why, "emu 写入在执行前被拒绝");
            self.controller.reject(self.next_cmd, wp, now);
            return;
        }
        tracing::info!(point = wp.key(), value, "emu 写入");
        self.controller
            .apply_write(self.next_cmd, Write { point: wp, value }, now);
    }

    fn dispatch(&mut self, actions: Vec<(usize, Dispatch)>) {
        for (unit, d) in actions {
            let result = match self.center.try_dispatch(&d.device, d.points) {
                Ok(()) => DispatchResult::Queued,
                Err(e) => {
                    tracing::warn!(device = %d.device, error = %e, "下发失败");
                    DispatchResult::Failed
                }
            };
            self.controller.on_dispatch(unit, result);
        }
    }

    fn publish(&mut self, mut station: StationState) {
        station.control.heartbeat = self.controller.bump_heartbeat();
        self.center
            .ingest(EMU_DEVICE_ID, self.table.render(&station));
        self.tx.send_replace(Arc::new(station));
    }

    /// 优雅退出：先清零并等待确认，再按 `exit_action` 停机或交给 PCS 看门狗。
    async fn shutdown(&mut self, period: Duration) {
        self.controller.set_ready(false);
        let station = self.sampler.sample(self.center, Instant::now());
        let zero = self.controller.shutdown_actions(&station, false);
        self.dispatch(zero);

        let tol = self.config.confirm_tolerance_kw;
        let deadline = Instant::now() + Duration::from_millis(self.config.confirm_timeout_ms);
        loop {
            let s = self.sampler.sample(self.center, Instant::now());
            let settled = s.units.iter().all(|u| {
                !matches!(u.health, Health::Online | Health::Faulted)
                    || u.p.is_none_or(|p| p.abs() <= tol)
            });
            if settled {
                break;
            }
            if Instant::now() >= deadline {
                tracing::warn!("退出时清零未在确认超时内完成");
                break;
            }
            tokio::time::sleep(period).await;
        }
        if self.config.exit_action == ExitAction::Stop {
            let s = self.sampler.sample(self.center, Instant::now());
            let actions = self.controller.shutdown_actions(&s, true);
            self.dispatch(actions);
        }
        let mut s = self.sampler.sample(self.center, Instant::now());
        s.control = self.controller.state().clone();
        self.tx.send_replace(Arc::new(s));
        // 让读取方看到控制层已停止，而不是继续读到最后一次的“正常”值。
        self.center
            .ingest(EMU_DEVICE_ID, vec![DataPoint::comm_status(true)]);
    }
}

/// 写库任务：参数快照变化即写入。写失败只记日志并在下次变化时重试，不影响控制。
async fn persist_loop(store: Store, mut rx: watch::Receiver<Persisted>) {
    while rx.changed().await.is_ok() {
        let p = rx.borrow_and_update().clone();
        if let Err(e) = store.save_params(&p).await {
            tracing::error!(error = %e, "保存控制参数失败");
        }
    }
}

/// 校验配置、读取持久化数据、注册 `emu` 下行通道、立即发布一次状态，并返回交给
/// `ShutdownManager::spawn` 的运行任务。
///
/// 首次发布在返回前完成，调用方随后启动的北向服务因此一定能看到 `emu` 设备。
/// 准入策略需要调用方通过 [`ControlHandle::admission`] 自行安装；安装前 `CommandService`
/// 的默认状态会拒绝写入，所以不会有未经准入的写入到达运行时。
pub async fn start(
    config: ControlConfig,
    known_devices: &HashSet<String>,
    center: &'static DataCenter,
    store: Store,
    token: CancellationToken,
) -> Result<(ControlHandle, impl Future<Output = ()> + Send + 'static), StartError> {
    config.validate(known_devices)?;
    let config = Arc::new(config);

    let mut controller = Controller::new(Arc::clone(&config));
    let saved = store.load_params().await?;
    if let Some(p) = &saved {
        controller.restore(p);
        if p.estop_active {
            tracing::warn!("恢复急停锁存：需要故障复归后才能运行");
        }
    }
    let schedule = ScheduleData {
        tariff: store.load_tariff().await?,
        curves: store.load_curves().await?,
    };
    controller.set_schedule(schedule.tariff.clone(), schedule.curves.clone());
    let (schedule_tx, schedule_rx) = watch::channel(Arc::new(schedule));
    let (persist_tx, persist_rx) = watch::channel(controller.persisted());

    let (down_tx, down_rx) = mpsc::channel(EMU_QUEUE);
    center
        .attach_downlink(EMU_DEVICE_ID, down_tx.clone())
        .map_err(|e| StartError::Downlink(e.to_string()))?;

    controller.set_ready(true);
    let mut sampler = Sampler::new(Arc::clone(&config));
    let table = EmuTable::new(&config);
    // 启动时只发布状态，不下发：第一个周期才开始控制。
    let mut initial = sampler.sample(center, Instant::now());
    initial.control = controller.state().clone();
    center.ingest(EMU_DEVICE_ID, table.render(&initial));
    let (tx, rx) = watch::channel(Arc::new(initial));

    let rated_kw = config.units.iter().map(|u| u.p_rated_kw).sum();
    let handle = ControlHandle {
        state: rx,
        schedule: ScheduleService {
            store: store.clone(),
            tx: Arc::new(schedule_tx),
            lock: Arc::new(Mutex::new(())),
            rated_kw,
        },
    };

    let period = Duration::from_millis(config.sample_interval_ms);
    let mut rt = Runtime {
        config: Arc::clone(&config),
        center,
        table,
        sampler,
        controller,
        rx: down_rx,
        tx,
        schedule: schedule_rx,
        persist: persist_tx,
        next_cmd: 0,
    };
    let task = async move {
        tracing::info!(
            version = rt.config.version,
            units = rt.config.units.len(),
            points = rt.table.len(),
            "站级控制已启动"
        );
        let persist = tokio::spawn(persist_loop(store.clone(), persist_rx));
        let mut tick = interval(period);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        tick.tick().await; // 首个 tick 立即返回
        loop {
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tick.tick() => {}
            }
            rt.cycle(Instant::now());
        }
        rt.shutdown(period).await;
        // 退出前同步保存最后一次参数，写库任务随发送端释放而结束。
        if let Err(e) = store.save_params(&rt.controller.persisted()).await {
            tracing::error!(error = %e, "退出时保存控制参数失败");
        }
        drop(rt);
        let _ = persist.await;
        center.detach_owned_downlink(EMU_DEVICE_ID, &down_tx);
        tracing::info!("站级控制已停止");
    };
    Ok((handle, task))
}
