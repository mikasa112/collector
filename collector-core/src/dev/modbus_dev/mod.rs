mod block;
mod device;
mod downlink;
mod error;
mod runner;

pub use device::ModbusDev;
pub use error::ModbusDevError;

use crate::dev::dev_config::{ModbusRtuConfig, ModbusTcpConfig};
use crate::dev::reconnect::serial_target;

#[derive(Clone)]
pub(super) enum Protocol {
    Tcp(ModbusTcpConfig),
    Rtu(ModbusRtuConfig),
}

impl Protocol {
    /// 连接目标，用于日志：`127.0.0.1:502 slave=1`、`/dev/ttyS1 9600 8N1 slave=1`。
    pub(super) fn target(&self) -> String {
        match self {
            Protocol::Tcp(c) => format!("{}:{} slave={}", c.ip, c.port, c.slave),
            Protocol::Rtu(c) => format!(
                "{} slave={}",
                serial_target(
                    &c.serial_tty,
                    c.baudrate,
                    c.data_bits,
                    &c.parity,
                    c.stop_bits
                ),
                c.slave
            ),
        }
    }

    pub(super) fn name(&self) -> &'static str {
        match self {
            Protocol::Tcp(_) => "ModbusTCP",
            Protocol::Rtu(_) => "ModbusRTU",
        }
    }
}
