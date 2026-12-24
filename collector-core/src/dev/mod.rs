use std::fmt;

use crate::{
    center::DataCenterError,
    dev::dev_config::{
        CanConfError, Dlt645ConfError, Iec104ConfError, Iec61850ConfError, ModbusRtuConfError,
        ModbusTcpConfError,
    },
};

#[cfg(target_os = "linux")]
pub(crate) mod can_dev;
pub(crate) mod dev_config;
pub(crate) mod dlt645_dev;
#[cfg(target_os = "linux")]
pub(crate) mod gpio;
#[cfg(target_os = "linux")]
pub(crate) mod iec60870_dev;
#[cfg(target_os = "linux")]
pub(crate) mod iec61850_dev;
pub mod manager;
pub(crate) mod modbus_dev;
pub mod state;

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("无效的ID")]
    InvalidId,
    #[error("无效的通信类型")]
    InvalidComType,
    #[error("不支持的通信类型")]
    UnSupportedComType,
    #[error("Modbus TCP配置错误: {0}")]
    ModbusTcpConfigError(#[from] ModbusTcpConfError),
    #[error("Modbus RTU配置错误: {0}")]
    ModbusRtuConfigError(#[from] ModbusRtuConfError),
    #[error("CAN配置错误: {0}")]
    CanConfigError(#[from] CanConfError),
    #[error("IEC104配置错误: {0}")]
    Iec104ConfigError(#[from] Iec104ConfError),
    #[error("IEC61850配置错误: {0}")]
    Iec61850ConfigError(#[from] Iec61850ConfError),
    #[error("DL/T 645配置错误: {0}")]
    Dlt645ConfigError(#[from] Dlt645ConfError),
    #[error("{0}找不到点位表")]
    NotFoundConfigs(String),
    #[error("数据中心错误: {0}")]
    DCenterError(#[from] DataCenterError),
    #[error("设备发生错误: {0}")]
    DevRuntimeError(#[from] Box<dyn std::error::Error>),
}

pub trait Identifiable: Sync + Send {
    fn id(&self) -> &str;
}

pub struct DevStr(pub &'static str);

impl Identifiable for DevStr {
    fn id(&self) -> &str {
        self.0
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    New = 0,
    Initializing = 1,
    Ready = 2,
    Starting = 3,
    Connecting = 4,
    Connected = 5,
    Running = 6,
    Stopping = 7,
    Stopped = 8,
    Failed = 9,
}

impl From<u8> for LifecycleState {
    fn from(value: u8) -> Self {
        match value {
            0 => LifecycleState::New,
            1 => LifecycleState::Initializing,
            2 => LifecycleState::Ready,
            3 => LifecycleState::Starting,
            4 => LifecycleState::Connecting,
            5 => LifecycleState::Connected,
            6 => LifecycleState::Running,
            7 => LifecycleState::Stopping,
            8 => LifecycleState::Stopped,
            9 => LifecycleState::Failed,
            _ => LifecycleState::Failed,
        }
    }
}

impl fmt::Display for LifecycleState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LifecycleState::New => write!(f, "新建"),
            LifecycleState::Initializing => write!(f, "初始化中"),
            LifecycleState::Ready => write!(f, "准备就绪"),
            LifecycleState::Starting => write!(f, "启动中"),
            LifecycleState::Connecting => write!(f, "连接中"),
            LifecycleState::Connected => write!(f, "连接成功"),
            LifecycleState::Running => write!(f, "运行中"),
            LifecycleState::Stopping => write!(f, "停止中"),
            LifecycleState::Stopped => write!(f, "停止成功"),
            LifecycleState::Failed => write!(f, "失败"),
        }
    }
}

#[async_trait::async_trait]
pub trait Lifecycle {
    fn init(&self) -> Result<(), DeviceError>;
    async fn start(&mut self) -> Result<(), DeviceError>;
    async fn stop(&self) -> Result<(), DeviceError>;
    fn state(&self) -> LifecycleState;
}

pub trait Executable: Identifiable + Lifecycle {}

mod backoff;
mod reconnect;
mod write_log;
