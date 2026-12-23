use serde::Deserialize;

/// 功能特性配置，对应 config.json 中的 `program` 字段
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Program {
    pub http: HttpProgram,
    #[serde(rename = "mod")]
    pub mod_: ModProgram,
    pub modbus_server: ModbusServerProgram,
    pub iec104_server: Iec104ServerProgram,
    pub control: ControlProgram,
}

/// 站级控制（EMU），配置文件格式见 `docs/control-architecture.md`
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default, deny_unknown_fields)]
pub struct ControlProgram {
    pub enable: bool,
    /// 控制配置 JSON 路径
    pub conf_path: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct HttpProgram {
    pub enable: bool,
    pub ip: String,
    pub port: u16,
}

impl Default for HttpProgram {
    fn default() -> Self {
        Self {
            enable: true,
            ip: "0.0.0.0".to_string(),
            port: 9091,
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct ModProgram {
    pub enable: bool,
    pub path: String,
}

impl Default for ModProgram {
    fn default() -> Self {
        Self {
            enable: true,
            path: "lua_scripts".to_string(),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct ModbusServerProgram {
    pub enable: bool,
    pub host: String,
    pub port: u16,
    pub conf_path: String,
}

/// 北向 IEC 104 子站，点表见 `docs/iec104_server_config.md`
#[derive(Deserialize, Debug, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Iec104ServerProgram {
    pub enable: bool,
    pub host: String,
    pub port: u16,
    /// 点表 xlsx 路径
    pub conf_path: String,
    /// 最大同时连接数，0 为库默认
    pub max_connections: i32,
    /// 多主站同时在线时各自独立收到突发上送
    pub multi_master: bool,
    /// 两步命令从选择到执行的最长间隔
    pub select_timeout_ms: u64,
    /// 为 true 时执行命令必须先有选择
    pub require_select: bool,
}

impl Default for Iec104ServerProgram {
    fn default() -> Self {
        Self {
            enable: false,
            host: "0.0.0.0".to_string(),
            port: 2404,
            conf_path: String::new(),
            max_connections: 0,
            multi_master: false,
            select_timeout_ms: 30_000,
            require_select: false,
        }
    }
}

impl Default for ModbusServerProgram {
    fn default() -> Self {
        Self {
            enable: false,
            host: "0.0.0.0".into(),
            port: 9092,
            conf_path: String::new(),
        }
    }
}

impl Program {
    pub fn validate(&self) -> Result<(), String> {
        for (name, host, port) in [
            ("http", &self.http.ip, self.http.port),
            (
                "modbus_server",
                &self.modbus_server.host,
                self.modbus_server.port,
            ),
            (
                "iec104_server",
                &self.iec104_server.host,
                self.iec104_server.port,
            ),
        ] {
            if host.parse::<std::net::IpAddr>().is_err() || port == 0 {
                return Err(format!("program.{name}: IP 地址无效或端口为 0"));
            }
        }
        for (field, enabled, value) in [
            ("mod.path", self.mod_.enable, &self.mod_.path),
            (
                "modbus_server.conf_path",
                self.modbus_server.enable,
                &self.modbus_server.conf_path,
            ),
            (
                "iec104_server.conf_path",
                self.iec104_server.enable,
                &self.iec104_server.conf_path,
            ),
            (
                "control.conf_path",
                self.control.enable,
                &self.control.conf_path,
            ),
        ] {
            if enabled && value.trim().is_empty() {
                return Err(format!("program.{field}: 启用时不能为空"));
            }
        }
        if self.iec104_server.max_connections < 0 || self.iec104_server.select_timeout_ms == 0 {
            return Err(
                "program.iec104_server: max_connections 必须非负，select_timeout_ms 必须大于 0"
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Program;

    #[test]
    fn control_requires_conf_path_only_when_enabled() {
        let off: Program = serde_json::from_str(r#"{"control":{"enable":false}}"#).unwrap();
        off.validate().unwrap();
        let bad: Program = serde_json::from_str(r#"{"control":{"enable":true}}"#).unwrap();
        assert!(bad.validate().unwrap_err().contains("control.conf_path"));
        let ok: Program =
            serde_json::from_str(r#"{"control":{"enable":true,"conf_path":"c.json"}}"#).unwrap();
        ok.validate().unwrap();
        assert!(serde_json::from_str::<Program>(r#"{"control":{"mode":"x"}}"#).is_err());
    }

    #[test]
    fn collection_program_rejects_retired_control_settings() {
        let program: Program =
            serde_json::from_str(r#"{"mod":{"enable":true},"http":{"enable":false}}"#).unwrap();
        assert!(program.mod_.enable);
        assert!(!program.http.enable);
        assert!(serde_json::from_str::<Program>(r#"{"emu":{"enable":true}}"#).is_err());
        assert!(serde_json::from_str::<Program>(r#"{"eg25_gl":{"enable":true}}"#).is_err());
        assert!(serde_json::from_str::<Program>(r#"{"mqtt":{"enable":true}}"#).is_err());
        assert!(
            serde_json::from_str::<crate::config::Project>(r#"{"devices":{},"mqtt_routes":[]}"#)
                .is_err()
        );
    }
}
