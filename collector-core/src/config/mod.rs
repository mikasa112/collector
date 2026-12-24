use calamine::{Data, DataType};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::fs;

pub mod can_conf;
pub mod config_provider;
pub mod dlt645_conf;
#[cfg(target_os = "linux")]
pub mod gpio_conf;
pub mod iec104_conf;
#[cfg(target_os = "linux")]
pub mod iec61850_conf;
pub mod modbus_conf;
#[cfg(target_os = "linux")]
pub mod north_iec104_conf;
pub mod north_modbus_conf;
pub mod program_conf;
mod validation;

#[derive(Debug, thiserror::Error)]
pub enum ConfigurationError {
    #[error("Invalid config: {0}")]
    Validation(String),
    #[error("Failed to read file: {0}")]
    ReadFileError(#[from] std::io::Error),
    #[error("Failed to parse config: {0}")]
    ParseJsonError(#[from] serde_json::Error),
}

#[derive(Debug)]
pub struct Configuration {
    pub source: String,
    pub project: Project,
}

impl Configuration {
    pub async fn new(path: String) -> Result<Self, ConfigurationError> {
        Self::from_json(fs::read_to_string(path).await?)
    }

    pub fn from_json(source: String) -> Result<Self, ConfigurationError> {
        let project: Project =
            serde_json::from_str(source.trim_start_matches('\u{feff}').trim_start())?;
        project.validate().map_err(ConfigurationError::Validation)?;
        Ok(Self { project, source })
    }

    pub async fn load_device_configs(&mut self) -> Result<(), ConfigurationError> {
        for (id, dev) in &mut self.project.devices {
            dev.protocol_configs = Some(load_protocol_configs(dev).await.map_err(|error| {
                ConfigurationError::Validation(format!("devices.{id}: {error}"))
            })?);
        }
        Ok(())
    }
}

async fn load_protocol_configs(dev: &Device) -> Result<ProtocolConfigs, String> {
    let Some(com) = dev.config.com_type else {
        return Err("缺少 com_type 或 register_file".into());
    };
    let Some(file) = dev.config.register_file.clone() else {
        return Err("缺少 com_type 或 register_file".into());
    };
    let dev_id = dev.id.clone();

    match com {
        ComType::ModbusTCP | ComType::ModbusRTU => {
            load_configs(
                file,
                dev_id,
                modbus_conf::build_configs,
                ProtocolConfigs::Modbus,
            )
            .await
        }
        #[cfg(target_os = "linux")]
        ComType::CAN => {
            load_configs(file, dev_id, can_conf::build_configs, ProtocolConfigs::CAN).await
        }
        #[cfg(not(target_os = "linux"))]
        ComType::CAN => Err("CAN is only supported on Linux".into()),
        ComType::IEC104 => {
            load_configs(
                file,
                dev_id,
                iec104_conf::build_configs,
                ProtocolConfigs::Iec104,
            )
            .await
        }
        #[cfg(target_os = "linux")]
        ComType::IEC61850 => {
            load_configs(
                file,
                dev_id,
                iec61850_conf::build_configs,
                ProtocolConfigs::Iec61850,
            )
            .await
        }
        #[cfg(not(target_os = "linux"))]
        ComType::IEC61850 => Err("IEC61850 is only supported on Linux".into()),
        ComType::DLT645 => {
            load_configs(
                file,
                dev_id,
                dlt645_conf::build_configs,
                ProtocolConfigs::Dlt645,
            )
            .await
        }
        #[cfg(target_os = "linux")]
        ComType::GPIO => {
            load_configs(
                file,
                dev_id,
                gpio_conf::build_configs,
                ProtocolConfigs::GPIO,
            )
            .await
        }
        #[cfg(not(target_os = "linux"))]
        ComType::GPIO => Err("GPIO is only supported on Linux".into()),
    }
}

async fn load_configs<T, E, B, W>(
    file: String,
    dev_id: Option<String>,
    build: B,
    wrap: W,
) -> Result<ProtocolConfigs, String>
where
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
    B: FnOnce(String) -> Result<T, E> + Send + 'static,
    W: FnOnce(T) -> ProtocolConfigs,
{
    let path = file.clone();
    let configs = tokio::task::spawn_blocking(move || build(file))
        .await
        .map_err(|e| format!("{dev_id:?}: 点表加载任务失败: {e}"))?
        .map_err(|e| format!("点表 {path}: {e}"))?;
    Ok(wrap(configs))
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub product_type: Option<String>,
    pub project: Option<String>,
    #[serde(default)]
    pub program: program_conf::Program,
    pub devices: HashMap<String, Device>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Device {
    #[serde(rename = "type")]
    pub device_type: Option<String>,
    pub id: Option<String>,
    pub desc: Option<String>,
    pub config: DeviceConfig,

    #[serde(skip)]
    pub protocol_configs: Option<ProtocolConfigs>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
pub enum ComType {
    #[serde(rename = "ModbusTCP")]
    ModbusTCP,
    #[serde(rename = "ModbusRTU")]
    ModbusRTU,
    #[serde(rename = "CAN")]
    CAN,
    #[serde(rename = "IEC104")]
    IEC104,
    #[serde(rename = "IEC61850")]
    IEC61850,
    #[serde(rename = "GPIO")]
    GPIO,
    #[serde(rename = "DLT645")]
    DLT645,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceConfig {
    #[serde(rename = "type")]
    pub device_type: Option<String>,
    pub com_type: Option<ComType>,
    pub register_file: Option<String>,
    pub interval: Option<u64>,
    pub timeout: Option<u64>,
    pub request_interval: Option<u64>,
    pub max_gap: Option<u16>,
    pub ip: Option<String>,
    pub port: Option<u16>,
    pub slave: Option<u8>,
    /// DL/T 645 电表地址(1~12 位十进制数字); 点表里没有单独写地址的点使用它
    #[serde(default)]
    pub meter_address: Option<String>,
    pub serial_tty: Option<String>,
    pub baud_rate: Option<u32>,
    pub data_bits: Option<u8>,
    pub parity: Option<String>,
    pub stop_bits: Option<u8>,
    pub interface: Option<String>,
    pub desc: Option<String>,
    /// IEC 61850 的 ISO 层地址参数(AP-Title、选择器), 不填则用库默认值
    #[serde(default)]
    pub iso: Option<IsoConfig>,
}

/// IEC 61850 MMS 连接的 ISO 层地址参数, 数值取自 ICD 里该 IED 的 `<Address>` 段。
///
/// `remote_*` 是对端 IED 的地址, `local_*` 是采集器自己的; 没填的项保持库的默认值。
/// 选择器是十六进制字节串(`"00 01"`), AP-Title 是空格或点分隔的 OID(`"1 3 9999 106"`)。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IsoConfig {
    pub remote_ap_title: Option<String>,
    pub remote_ae_qualifier: Option<i32>,
    pub remote_psel: Option<String>,
    pub remote_ssel: Option<String>,
    pub remote_tsel: Option<String>,
    pub local_ap_title: Option<String>,
    pub local_ae_qualifier: Option<i32>,
    pub local_psel: Option<String>,
    pub local_ssel: Option<String>,
    pub local_tsel: Option<String>,
}

#[cfg(target_os = "linux")]
impl From<IsoConfig> for collector_iec61850::IsoParams {
    fn from(c: IsoConfig) -> Self {
        Self {
            remote_ap_title: c.remote_ap_title,
            remote_ae_qualifier: c.remote_ae_qualifier,
            remote_psel: c.remote_psel,
            remote_ssel: c.remote_ssel,
            remote_tsel: c.remote_tsel,
            local_ap_title: c.local_ap_title,
            local_ae_qualifier: c.local_ae_qualifier,
            local_psel: c.local_psel,
            local_ssel: c.local_ssel,
            local_tsel: c.local_tsel,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ProtocolConfigs {
    Modbus(modbus_conf::ModbusConfigs),
    Iec104(iec104_conf::Iec104Configs),
    #[cfg(target_os = "linux")]
    Iec61850(iec61850_conf::Iec61850Configs),
    Dlt645(dlt645_conf::Dlt645Configs),
    #[cfg(target_os = "linux")]
    CAN(can_conf::CanConfigs),
    #[cfg(target_os = "linux")]
    GPIO(gpio_conf::GpioConfigs),
    None,
}

/// 支持数值单元格和文本格式的数字（如单元格被设为"文本"后填入的 "0.1"）。
pub(crate) fn required_f64(row: &[Data], idx: usize, field: &str) -> Result<f64, anyhow::Error> {
    let cell = row
        .get(idx)
        .ok_or_else(|| anyhow::Error::msg(format!("{field}不能为空")))?;
    if let Some(v) = cell.get_float() {
        return Ok(v);
    }
    if let Some(v) = cell.get_int() {
        return Ok(v as f64);
    }
    let text = cell
        .get_string()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::Error::msg(format!("{field}不能为空")))?;
    text.parse::<f64>()
        .map_err(|_| anyhow::Error::msg(format!("{field}格式错误: {text}")))
}

pub(crate) fn required_str<'a>(
    row: &'a [Data],
    idx: usize,
    field: &str,
) -> Result<&'a str, anyhow::Error> {
    row.get(idx)
        .and_then(|cell| cell.get_string())
        .ok_or_else(|| anyhow::Error::msg(format!("{field}不能为空")))
}

pub(crate) fn required_shared_str(
    row: &[Data],
    idx: usize,
    field: &str,
) -> Result<Arc<str>, anyhow::Error> {
    Ok(Arc::from(required_str(row, idx, field)?))
}

pub(crate) fn optional_shared_str(row: &[Data], idx: usize) -> Option<Arc<str>> {
    row.get(idx)
        .and_then(|cell| cell.get_string())
        .map(Arc::from)
}

/// 获取u16近似整数
pub(crate) fn required_usize_integerish(
    row: &[Data],
    idx: usize,
    field: &str,
) -> Result<usize, anyhow::Error> {
    let Some(cell) = row.get(idx) else {
        return Err(anyhow::Error::msg(format!("{field}不能为空")));
    };
    if let Some(v) = cell.get_int() {
        return usize::try_from(v).map_err(|_| anyhow::Error::msg(format!("{field}超出范围")));
    }
    if let Some(v) = cell.get_float() {
        if !v.is_finite() || v.fract().abs() > f64::EPSILON {
            return Err(anyhow::Error::msg(format!("{field}必须是整数")));
        }
        return Ok(v as usize);
    }
    Err(anyhow::Error::msg(format!("{field}不能为空")))
}

pub(crate) fn required_hex(row: &[Data], idx: usize, field: &str) -> Result<u32, anyhow::Error> {
    let str = row
        .get(idx)
        .and_then(|cell| cell.get_string())
        .ok_or_else(|| anyhow::Error::msg(format!("{field}不能为空")))?
        .trim();
    let str = str.strip_prefix("0x").unwrap_or(str);
    u32::from_str_radix(str, 16).map_err(|_| anyhow::Error::msg(format!("{field}格式错误")))
}

/// 解析可选的状态字/告警位列：留空返回 `None`；有内容但解析失败时记录 WARN 并返回 `None`。
///
/// 这类列写错（如告警位不足 16 行、缺少竖线）如果静默丢弃，该点位的状态或告警会在运行时
/// 悄悄消失；统一在这里告警，并带上协议与点位信息，便于对照点表修正。
pub(crate) fn parse_optional_column<T>(
    protocol: &str,
    point: &str,
    field: &str,
    row: &[Data],
    idx: usize,
    parse: impl FnOnce(&str) -> Result<T, anyhow::Error>,
) -> Option<Arc<T>> {
    let text = row.get(idx)?.get_string()?;
    if text.trim().is_empty() {
        return None;
    }
    match parse(text) {
        Ok(v) => Some(Arc::new(v)),
        Err(err) => {
            tracing::warn!("{protocol}点表点位 {point} 的 {field} 解析失败, 已忽略: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::point::Bits;
    use std::sync::{Arc as StdArc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    /// 捕获 tracing 的 WARN 消息，验证解析失败确实有日志。
    struct Capture(StdArc<Mutex<Vec<String>>>);

    struct Message(String);
    impl Visit for Message {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut msg = Message(String::new());
            event.record(&mut msg);
            self.0.lock().unwrap().push(msg.0);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    fn warn_logs(f: impl FnOnce()) -> Vec<String> {
        let logs = StdArc::new(Mutex::new(Vec::new()));
        tracing::subscriber::with_default(Capture(logs.clone()), f);
        logs.lock().unwrap().clone()
    }

    #[test]
    fn malformed_alarm_bits_are_reported_not_silently_dropped() {
        let row = vec![Data::String("只有一行".into())];
        let logs = warn_logs(|| {
            let v =
                parse_optional_column("Modbus", "faultW1(故障字1)", "告警位", &row, 0, |s| {
                    Bits::try_from(s)
                });
            assert!(v.is_none());
        });
        assert_eq!(logs.len(), 1, "应当输出一条 WARN: {logs:?}");
        assert!(logs[0].contains("Modbus"), "{logs:?}");
        assert!(logs[0].contains("faultW1(故障字1)"), "{logs:?}");
        assert!(logs[0].contains("告警位"), "{logs:?}");
        assert!(logs[0].contains("expected 16 values"), "{logs:?}");
    }

    #[test]
    fn blank_cell_is_not_reported() {
        let row = vec![Data::String("  ".into())];
        let logs = warn_logs(|| {
            assert!(
                parse_optional_column("Modbus", "x", "告警位", &row, 0, |s| Bits::try_from(s))
                    .is_none()
            );
        });
        assert!(logs.is_empty(), "{logs:?}");
    }

    #[test]
    fn valid_column_parses() {
        let mut lines = vec!["保留|reserved|0".to_string(); 16];
        lines[0] = "过流|overcurrent|2".into();
        let row = vec![Data::String(lines.join("\n"))];
        let logs = warn_logs(|| {
            let bits =
                parse_optional_column("Modbus", "x", "告警位", &row, 0, |s| Bits::try_from(s))
                    .expect("应当解析成功");
            assert_eq!(&*bits.bits[0].zh, "过流");
        });
        assert!(logs.is_empty(), "{logs:?}");
    }
}
