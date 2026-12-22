use collector_core::config::{Configuration, ProtocolConfigs};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../config/config.json")).unwrap()
}

#[tokio::test]
async fn workbook_export_loads_in_rust_and_loads_the_pcs_point_table() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let output = std::env::temp_dir().join(format!("collector-config-{}.json", std::process::id()));
    let result = Command::new("python3")
        .current_dir(root)
        .args([
            "scripts/export_config_from_xlsm.py",
            "config/配置_开发机_测试.xlsx",
        ])
        .arg(&output)
        .output()
        .expect("python3 is required for the workbook contract test");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let raw = std::fs::read_to_string(&output).unwrap();
    std::fs::remove_file(output).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&raw).unwrap(), fixture());
    let mut config = Configuration::from_json(raw).unwrap();
    assert!(config.project.program.http.enable);
    assert!(config.project.program.mod_.enable);
    assert!(!config.project.program.modbus_server.enable);
    assert!(!config.project.program.iec104_server.enable);
    let pcs = config.project.devices.get_mut("pcs").unwrap();
    assert_eq!(pcs.device_type.as_deref(), Some("PCS"));
    let point_file = pcs.config.register_file.as_ref().unwrap();
    pcs.config.register_file = Some(root.join(point_file).to_str().unwrap().into());
    config.load_device_configs().await.unwrap();
    assert!(matches!(
        config.project.devices["pcs"].protocol_configs,
        Some(ProtocolConfigs::Modbus(_))
    ));
}

#[test]
fn rejects_invalid_settings_and_retired_keys() {
    for (pointer, value) in [
        ("/program/http/port", json!(0)),
        ("/program/http/ip", json!("bad")),
        ("/program/modbus_server/enable", json!(true)),
        ("/program/iec104_server/enable", json!(true)),
        ("/devices/pcs/id", json!("other")),
        ("/devices/pcs/type", json!("other")),
        ("/devices/pcs/config/interval", json!(0)),
        ("/devices/pcs/config/timeout", json!(null)),
        ("/devices/pcs/config/port", json!(65536)),
    ] {
        let mut data = fixture();
        *data.pointer_mut(pointer).unwrap() = value;
        assert!(
            Configuration::from_json(data.to_string()).is_err(),
            "{pointer}"
        );
    }
    for key in ["north_modbus", "north_iec104", "mqtt", "emu"] {
        let mut data = fixture();
        data["program"][key] = json!({"enable": false});
        assert!(Configuration::from_json(data.to_string()).is_err(), "{key}");
    }
    let mut data = fixture();
    data["devices"]["pcs"]["config"]["registerFile"] = json!("typo.xlsx");
    assert!(Configuration::from_json(data.to_string()).is_err());
}

#[test]
fn optional_defaults_and_bom_are_supported() {
    let config = Configuration::from_json("\u{feff} \n{\"devices\":{}}".into()).unwrap();
    assert_eq!(config.project.program.modbus_server.port, 9092);
    assert_eq!(
        config.project.program.iec104_server.select_timeout_ms,
        30_000
    );
    assert!(config.source.starts_with('\u{feff}'));
}

#[tokio::test]
async fn missing_point_table_returns_device_and_path() {
    let mut data = fixture();
    data["devices"]["pcs"]["config"]["register_file"] = json!("/nonexistent/collector-points.xlsx");
    let mut config = Configuration::from_json(data.to_string()).unwrap();
    let error = config.load_device_configs().await.unwrap_err().to_string();
    assert!(error.contains("pcs"), "{error}");
    assert!(
        error.contains("/nonexistent/collector-points.xlsx"),
        "{error}"
    );
}
