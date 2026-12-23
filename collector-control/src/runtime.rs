//! 控制运行时：周期采样 → 处理写入 → 控制器一步 → 下发 → 发布 `emu` 状态。
//!
//! 运行时独占控制器和采样状态。对外只提供 [`ControlHandle`]：最新状态的只读视图与准入策略。
//! `emu` 的写入经 `CommandService` 准入后进入 `emu` 下行通道，在下一个周期执行。

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_core::center::DataCenter;
use collector_core::command::AdmissionPolicy;
use collector_core::core::point::{DataPoint, DownDataPoint};
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::command::{EmuAdmission, Write, WritePoint, check_state, check_value};
use crate::config::{ConfigError, ControlConfig, EMU_DEVICE_ID, ExitAction};
use crate::controller::{Controller, Dispatch, DispatchResult};
use crate::emu::EmuTable;
use crate::input::Sampler;
use crate::model::{Health, StationState};

/// `emu` 下行队列长度。写入在每个周期全部取出执行，这只是突发缓冲。
const EMU_QUEUE: usize = 64;

#[derive(Clone)]
pub struct ControlHandle {
    state: watch::Receiver<Arc<StationState>>,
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
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("注册 `emu` 下行通道失败: {0}")]
    Downlink(String),
}

struct Runtime {
    config: Arc<ControlConfig>,
    center: &'static DataCenter,
    table: EmuTable,
    sampler: Sampler,
    controller: Controller,
    rx: mpsc::Receiver<Vec<DownDataPoint>>,
    tx: watch::Sender<Arc<StationState>>,
    next_cmd: u32,
}

impl Runtime {
    /// 一个控制周期。
    fn cycle(&mut self, now: Instant) {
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

/// 校验配置、注册 `emu` 下行通道、立即发布一次状态，并返回交给 `ShutdownManager::spawn`
/// 的运行任务。
///
/// 首次发布在返回前同步完成，调用方随后启动的北向服务因此一定能看到 `emu` 设备。
/// 准入策略需要调用方通过 [`ControlHandle::admission`] 自行安装；安装前 `CommandService`
/// 的默认状态会拒绝写入，所以不会有未经准入的写入到达运行时。
pub fn start(
    config: ControlConfig,
    known_devices: &HashSet<String>,
    center: &'static DataCenter,
    token: CancellationToken,
) -> Result<(ControlHandle, impl Future<Output = ()> + Send + 'static), StartError> {
    config.validate(known_devices)?;
    let config = Arc::new(config);
    let (down_tx, down_rx) = mpsc::channel(EMU_QUEUE);
    center
        .attach_downlink(EMU_DEVICE_ID, down_tx.clone())
        .map_err(|e| StartError::Downlink(e.to_string()))?;

    let mut controller = Controller::new(Arc::clone(&config));
    controller.set_ready(true);
    let mut sampler = Sampler::new(Arc::clone(&config));
    let table = EmuTable::new(&config);
    // 启动时只发布状态，不下发：第一个周期才开始控制。
    let mut initial = sampler.sample(center, Instant::now());
    initial.control = controller.state().clone();
    center.ingest(EMU_DEVICE_ID, table.render(&initial));
    let (tx, rx) = watch::channel(Arc::new(initial));

    let period = Duration::from_millis(config.sample_interval_ms);
    let mut rt = Runtime {
        config: Arc::clone(&config),
        center,
        table,
        sampler,
        controller,
        rx: down_rx,
        tx,
        next_cmd: 0,
    };
    let task = async move {
        tracing::info!(
            version = rt.config.version,
            units = rt.config.units.len(),
            points = rt.table.len(),
            "站级控制已启动"
        );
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
        center.detach_owned_downlink(EMU_DEVICE_ID, &down_tx);
        tracing::info!("站级控制已停止");
    };
    Ok((ControlHandle { state: rx }, task))
}
