#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("脚本命令队列已满")]
    QueueFull,
    #[error("Lua错误: {0}")]
    Lua(#[from] mlua::Error),
    #[error("Scheduler错误: {0}")]
    Scheduler(#[from] SchedulerError),
    #[error("引擎已关闭，无法发送命令")]
    EngineClosed,
    #[error("脚本加载失败: {0}")]
    ScriptLoad(String),
}

#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    #[error("timer task not found")]
    TaskNotFound,
}

impl<T> From<tokio::sync::mpsc::error::TrySendError<T>> for Error {
    fn from(error: tokio::sync::mpsc::error::TrySendError<T>) -> Self {
        match error {
            tokio::sync::mpsc::error::TrySendError::Full(_) => Self::QueueFull,
            tokio::sync::mpsc::error::TrySendError::Closed(_) => Self::EngineClosed,
        }
    }
}
