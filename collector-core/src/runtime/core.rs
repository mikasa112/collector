use tokio::sync::OnceCell;

use crate::{
    runtime::{RuntimeError, emu::RuntimeEmu, planned_curve::RuntimePlannedCurve},
    utils::database::get_database,
};

static RUNTIME: OnceCell<Runtime> = OnceCell::const_new();

pub struct Runtime {
    pub planned_curve: RuntimePlannedCurve,
    pub emu_runtime: RuntimeEmu,
}

impl Runtime {
    async fn new() -> Result<Self, RuntimeError> {
        let pool = get_database().expect("初始化数据库失败");
        let planned_curve = RuntimePlannedCurve::new(pool.clone()).await?;
        let emu_runtime = RuntimeEmu::new().await?;
        Ok(Self {
            planned_curve,
            emu_runtime,
        })
    }
}

pub async fn get_runtime() -> Result<&'static Runtime, RuntimeError> {
    RUNTIME.get_or_try_init(Runtime::new).await
}

/// 同步读取已初始化的运行时；尚未初始化（EMU 未启用，或早于启动流程中调用）时返回 `None`。
/// 供不能 `.await` 的场景使用，例如北向下发门禁 [`collector_core::dispatch::NorthboundGate::allow`]。
pub fn try_get_runtime() -> Option<&'static Runtime> {
    RUNTIME.get()
}
