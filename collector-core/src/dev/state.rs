use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use tracing::{debug, info};

use crate::dev::LifecycleState;

/// 设备生命周期状态的共享原子封装。
///
/// 用于在设备实例、后台任务等多个持有方之间安全共享状态，
/// 并统一状态读写和日志输出逻辑。
#[derive(Clone, Debug)]
pub struct SharedState(Arc<AtomicU8>);

impl SharedState {
    /// 使用给定的初始生命周期状态创建共享状态。
    pub fn new(initial: LifecycleState) -> Self {
        Self(Arc::new(AtomicU8::new(initial as u8)))
    }

    /// 读取当前生命周期状态。
    pub fn load(&self) -> LifecycleState {
        self.0.load(Ordering::Acquire).into()
    }

    /// 仅当当前状态等于 `from` 时，原子地更新为 `to`。
    ///
    /// 返回值表示这次状态迁移是否成功。
    pub fn cas(&self, from: LifecycleState, to: LifecycleState) -> bool {
        self.0
            .compare_exchange(from as u8, to as u8, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// 直接写入目标状态，并记录状态迁移日志。
    pub fn store(&self, id: &str, to: LifecycleState) {
        let from: LifecycleState = self.0.swap(to as u8, Ordering::AcqRel).into();
        if from != to {
            info!("[{}] {} -> {}", id, from, to);
        }
    }

    /// 同 [`Self::store`]，但迁移日志只记 DEBUG。
    ///
    /// 用于重连循环里反复出现的 连接中/失败 迁移，避免设备离线时刷屏；
    /// 离线与恢复由重连器另行汇总记录。
    pub fn store_quiet(&self, id: &str, to: LifecycleState) {
        let from: LifecycleState = self.0.swap(to as u8, Ordering::AcqRel).into();
        if from != to {
            debug!("[{}] {} -> {}", id, from, to);
        }
    }
}
