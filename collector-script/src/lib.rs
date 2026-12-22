//! Lua 脚本子系统：VM、调度、事件、热更新和采集器宿主 API。
//! 由应用层独立启动，不依赖 collector-engine。

mod api;
mod budget;
mod engine;
mod errors;
mod eventbus;
mod global_bus;
mod hook;
mod introspect;
mod manifest;
mod scheduler;
pub mod script_loader;
mod script_manager;
mod timer_task;
mod watcher;

pub use api::store::LuaStore;
pub use engine::{ModEngine, ModEngineHandle};
pub use global_bus::GlobalBus;
pub use introspect::{EngineSnapshot, ScriptInfo, ScriptStatus};
pub use script_manager::ScriptManager;
pub type Result<T> = std::result::Result<T, errors::Error>;
