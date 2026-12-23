//! 控制运行时：周期采样、汇聚并发布 `emu` 状态。
//!
//! 运行时独占采样状态，对外只通过 [`ControlHandle`] 提供最新状态的只读视图。

use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use collector_core::center::DataCenter;
use collector_core::core::point::DataPoint;
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;

use crate::config::{ConfigError, ControlConfig, EMU_DEVICE_ID};
use crate::emu::EmuTable;
use crate::input::Sampler;
use crate::model::StationState;

#[derive(Clone)]
pub struct ControlHandle {
    state: watch::Receiver<Arc<StationState>>,
}

impl ControlHandle {
    /// 最近一次采样得到的站状态。
    pub fn state(&self) -> Arc<StationState> {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<Arc<StationState>> {
        self.state.clone()
    }
}

/// 校验配置、立即发布一次 `emu` 状态，并返回需要交给 `ShutdownManager::spawn` 的运行任务。
///
/// 首次发布在返回前同步完成，调用方随后启动的北向服务因此一定能看到 `emu` 设备。
pub fn start(
    config: ControlConfig,
    known_devices: &HashSet<String>,
    center: &'static DataCenter,
    token: CancellationToken,
) -> Result<(ControlHandle, impl Future<Output = ()> + Send + 'static), ConfigError> {
    config.validate(known_devices)?;
    let config = Arc::new(config);
    let table = EmuTable::new(&config);
    let mut sampler = Sampler::new(Arc::clone(&config));

    let initial = sampler.sample(center, Instant::now());
    center.ingest(EMU_DEVICE_ID, table.render(&initial));
    let (tx, rx) = watch::channel(Arc::new(initial));

    let period = Duration::from_millis(config.sample_interval_ms);
    let task = async move {
        tracing::info!(
            version = config.version,
            units = config.units.len(),
            points = table.len(),
            "站级控制已启动（只读）"
        );
        let mut tick = interval(period);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        tick.tick().await; // 首个 tick 立即返回，首次发布已在 start 中完成
        loop {
            tokio::select! {
                _ = token.cancelled() => break,
                _ = tick.tick() => {}
            }
            let state = sampler.sample(center, Instant::now());
            center.ingest(EMU_DEVICE_ID, table.render(&state));
            tx.send_replace(Arc::new(state));
        }
        // 让读取方看到控制层已停止，而不是继续读到最后一次的“正常”值。
        center.ingest(EMU_DEVICE_ID, vec![DataPoint::comm_status(true)]);
        tracing::info!("站级控制已停止");
    };
    Ok((ControlHandle { state: rx }, task))
}
