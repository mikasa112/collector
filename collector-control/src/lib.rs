//! 站级能量管理（EMU）与协调控制。设计见 `docs/control-architecture.md`。
//!
//! 依赖方向：本 crate 依赖 `collector-core`，反向不成立。当前阶段（P1）只读：
//! 采样设备数据、汇聚站状态并发布 `emu` 虚拟设备，不向任何设备下发。

pub mod allocate;
pub mod command;
pub mod config;
pub mod controller;
pub mod emu;
pub mod energy;
pub mod events;
pub mod grid;
pub mod input;
pub mod model;
pub mod planner;
pub mod runtime;
pub mod schedule;
pub mod store;

pub use config::{ConfigError, ControlConfig, EMU_DEVICE_ID};
pub use runtime::{
    ControlHandle, Reload, ScheduleData, ScheduleError, ScheduleService, StartError, start,
};
pub use store::Store;
