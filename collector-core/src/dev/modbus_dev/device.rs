use std::time::Duration;

use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio::time;
use tracing::{info, warn};

use crate::center::{DataCenterError, data_center};
use crate::config::modbus_conf::ModbusConfigs;
use crate::config::{self, Device};
use crate::core::point::DownDataPoint;
use crate::dev::modbus_dev::Protocol;
use crate::dev::{
    DeviceError, Executable, Identifiable, Lifecycle, LifecycleState,
    dev_config::{ModbusRtuConfig, ModbusTcpConfig},
    state::SharedState,
};

use super::runner::ModbusRunner;
use crate::dev::reconnect::fmt_duration;

pub struct ModbusDev {
    id: String,
    protocol: Protocol,
    configs: ModbusConfigs,
    state: SharedState,
    stop_tx: watch::Sender<bool>,
    stop_rx: watch::Receiver<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl ModbusDev {
    /// 解析并根据配置新建一个接口为Modbus的设备
    /// # 参数
    /// - `dev`: 设备配置信息
    /// # 返回值
    /// - `Result<Self, DeviceError>`: 新建的设备实例或错误信息
    pub fn new(dev: Device) -> Result<Self, DeviceError> {
        let Some(id) = dev.id else {
            return Err(DeviceError::InvalidId);
        };
        let Some(com_type) = dev.config.com_type else {
            return Err(DeviceError::InvalidComType);
        };
        let Some(configs) = dev.protocol_configs else {
            return Err(DeviceError::NotFoundConfigs(id));
        };
        let configs: ModbusConfigs = match configs {
            config::ProtocolConfigs::Modbus(modbus_configs) => modbus_configs,
            config::ProtocolConfigs::Iec104(_) | config::ProtocolConfigs::Dlt645(_) => {
                return Err(DeviceError::UnSupportedComType);
            }
            #[cfg(target_os = "linux")]
            config::ProtocolConfigs::Iec61850(_)
            | config::ProtocolConfigs::CAN(_)
            | config::ProtocolConfigs::GPIO(_) => {
                return Err(DeviceError::UnSupportedComType);
            }
            config::ProtocolConfigs::None => {
                return Err(DeviceError::NotFoundConfigs(id));
            }
        }
        .into_iter()
        .filter(|cfg| cfg.enable)
        .collect();
        let protocol = match com_type {
            config::ComType::ModbusTCP => {
                let tcp_config = ModbusTcpConfig::try_from(dev.config)?;
                Ok(Protocol::Tcp(tcp_config))
            }
            config::ComType::ModbusRTU => {
                let rtu_config = ModbusRtuConfig::try_from(dev.config)?;
                Ok(Protocol::Rtu(rtu_config))
            }
            _ => Err(DeviceError::UnSupportedComType),
        }?;
        // 初始生命周期
        let state = SharedState::new(LifecycleState::New);
        let (stop_tx, stop_rx) = watch::channel(false);
        let interval = match &protocol {
            Protocol::Tcp(c) => c.interval,
            Protocol::Rtu(c) => c.interval,
        };
        info!(
            "[{}] 配置已加载: {} {}, 点位 {} 个, 周期 {}",
            id,
            protocol.name(),
            protocol.target(),
            configs.len(),
            fmt_duration(Duration::from_millis(interval))
        );
        Ok(ModbusDev {
            id,
            protocol,
            state,
            configs,
            stop_tx,
            stop_rx,
            task: Mutex::new(None),
        })
    }

    /// 获取设备的生命周期状态
    /// # 返回值
    /// - `LifecycleState`: 设备的生命周期状态
    fn load_state(&self) -> LifecycleState {
        self.state.load()
    }

    /// 改变设备的生命周期状态
    /// # 参数
    /// - `from`: 当前状态
    /// - `to`: 目标状态
    /// # 返回值
    /// - `bool`: 是否成功改变状态
    fn cas_state(&self, from: LifecycleState, to: LifecycleState) -> bool {
        self.state.cas(from, to)
    }

    /// 存储设备的生命周期状态
    /// # 参数
    /// - `to`: 目标状态
    fn store_state(&self, to: LifecycleState) {
        self.state.store(&self.id, to);
    }
}

impl Identifiable for ModbusDev {
    fn id(&self) -> &str {
        &self.id
    }
}

#[async_trait::async_trait]
impl Lifecycle for ModbusDev {
    /// 初始化生命周期
    fn init(&self) -> Result<(), DeviceError> {
        //将状态从New转为Initializing
        if !self.cas_state(LifecycleState::New, LifecycleState::Initializing) {
            return Ok(());
        }
        self.store_state(LifecycleState::Ready);
        Ok(())
    }

    /// 启动生命周期
    async fn start(&mut self) -> Result<(), DeviceError> {
        //尝试将状态改为启动中，如果失败则不动作
        let ok = self.cas_state(LifecycleState::Ready, LifecycleState::Starting)
            || self.cas_state(LifecycleState::Stopped, LifecycleState::Starting);
        if !ok {
            return Ok(());
        }
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<DownDataPoint>>(16);
        //将设备注册到消息中心
        match data_center().attach_downlink(&self.id, tx.clone()) {
            Ok(()) => {}
            Err(DataCenterError::DevHasRegister(_)) => {
                data_center().detach_downlink(&self.id);
                if let Err(err) = data_center().attach_downlink(&self.id, tx) {
                    warn!("[{}] 重新注册数据中心失败: {}", self.id, err);
                    return Ok(());
                }
            }
            Err(err) => {
                warn!("[{}] 重新注册数据中心失败: {}", self.id, err);
                return Ok(());
            }
        }
        let _ = self.stop_tx.send(false);
        let mut task_guard = self.task.lock().await;
        //如果有旧的任务，先取消
        if let Some(handle) = task_guard.take() {
            handle.abort();
        }
        let runner = ModbusRunner {
            id: self.id.clone(),
            protocol: self.protocol.clone(),
            configs: self.configs.clone(),
            state: self.state.clone(),
            stop_rx: self.stop_rx.clone(),
            rx,
        };
        //启动任务
        let handle = tokio::spawn(async move {
            runner.run().await;
        });
        //把任务放回去
        *task_guard = Some(handle);
        Ok(())
    }

    /// 停止设备
    async fn stop(&self) -> Result<(), DeviceError> {
        let _ = self.stop_tx.send(true);
        let cur = self.load_state();
        match cur {
            LifecycleState::Stopped => return Ok(()),
            LifecycleState::New | LifecycleState::Ready => {
                self.store_state(LifecycleState::Stopped);
                data_center().detach_downlink(&self.id);
                return Ok(());
            }
            LifecycleState::Stopping => {}
            _ => {
                let _ = self.cas_state(cur, LifecycleState::Stopping);
            }
        }
        //注销设备
        data_center().detach_downlink(&self.id);
        let mut task_guard = self.task.lock().await;
        if let Some(mut handle) = task_guard.take() {
            //等待任务结束
            tokio::select! {
                _ = time::sleep(Duration::from_secs(3)) => {
                    handle.abort();
                }
                _ = &mut handle => {}
            }
        }
        Ok(())
    }

    fn state(&self) -> LifecycleState {
        self.load_state()
    }
}

impl Executable for ModbusDev {}
