use super::{ComType, DeviceConfig, Project};
use crate::dev::dev_config::*;

impl Project {
    /// 启动与管理 API 共用的配置校验；路径以进程工作目录为基准。
    pub fn validate(&self) -> Result<(), String> {
        self.program.validate()?;
        for (id, device) in &self.devices {
            if id.trim().is_empty() || device.id.as_deref() != Some(id.as_str()) {
                return Err(format!("devices.{id}: id 必须非空且与映射键一致"));
            }
            if let (Some(kind), Some(config_kind)) =
                (&device.device_type, &device.config.device_type)
                && !kind.is_empty()
                && !config_kind.is_empty()
                && kind != config_kind
            {
                return Err(format!("devices.{id}: type 与 config.type 不一致"));
            }
            device
                .config
                .validate()
                .map_err(|e| format!("devices.{id}.config: {e}"))?;
        }
        Ok(())
    }
}

fn nonempty(value: &Option<String>, field: &str) -> Result<(), String> {
    if value.as_ref().is_none_or(|v| v.trim().is_empty()) {
        return Err(format!("{field} 不能为空"));
    }
    Ok(())
}

impl DeviceConfig {
    fn validate(&self) -> Result<(), String> {
        nonempty(&self.register_file, "register_file")?;
        let protocol = self.com_type.ok_or("com_type 不能为空")?;
        if self.port == Some(0) || self.timeout == Some(0) || self.baud_rate == Some(0) {
            return Err("port、timeout、baud_rate 必须大于 0".into());
        }
        if let Some(ip) = &self.ip
            && ip.parse::<std::net::IpAddr>().is_err()
        {
            return Err("ip 必须为 IPv4/IPv6 地址".into());
        }
        if self.data_bits.is_some_and(|v| !(5..=8).contains(&v))
            || self.stop_bits.is_some_and(|v| !(1..=2).contains(&v))
            || self
                .parity
                .as_deref()
                .is_some_and(|v| !matches!(v, "N" | "E" | "O"))
        {
            return Err("串口参数无效：data_bits=5..8、stop_bits=1..2、parity=N/E/O".into());
        }
        if let Some(address) = &self.meter_address
            && (!(1..=12).contains(&address.len()) || !address.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("meter_address 必须为 1..12 位十进制数字".into());
        }
        if matches!(
            protocol,
            ComType::ModbusTCP | ComType::ModbusRTU | ComType::CAN
        ) && self.interval == Some(0)
        {
            return Err("interval 必须大于 0".into());
        }
        if matches!(protocol, ComType::ModbusRTU | ComType::DLT645) {
            nonempty(&self.serial_tty, "serial_tty")?;
        }
        if protocol == ComType::CAN {
            nonempty(&self.interface, "interface")?;
        }
        // 复用协议连接参数转换，避免两套必填项和 ISO 参数校验。
        macro_rules! check {
            ($config:ty) => {
                <$config>::try_from(self.clone())
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };
        }
        match protocol {
            ComType::ModbusTCP => check!(ModbusTcpConfig),
            ComType::ModbusRTU => check!(ModbusRtuConfig),
            ComType::DLT645 => check!(Dlt645DeviceConfig),
            #[cfg(target_os = "linux")]
            ComType::CAN => check!(CanDeviceConfig),
            #[cfg(target_os = "linux")]
            ComType::IEC104 => check!(Iec104DeviceConfig),
            #[cfg(target_os = "linux")]
            ComType::IEC61850 => check!(Iec61850DeviceConfig),
            #[cfg(target_os = "linux")]
            ComType::GPIO => Ok(()),
            #[cfg(not(target_os = "linux"))]
            _ => Err(format!("{protocol:?} 仅支持 Linux")),
        }
    }
}
