//! Classification comes from loaded protocol definitions, never point names or values.
use collector_core::{
    config::{Device, ProtocolConfigs},
    core::point::{DataPoint, Val, Words},
};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

pub type PointCatalog = HashMap<String, Vec<PointDefinition>>;

#[derive(Debug, Clone, Serialize)]
pub struct PointDefinition {
    pub id: u32,
    pub key: String,
    pub name: String,
    pub name_en: String,
    pub kind: &'static str,
    pub writable: bool,
    pub unit: Option<String>,
    pub words: Option<Arc<Words>>,
}

impl PointDefinition {
    fn new(point: DataPoint, kind: &'static str, writable: bool) -> Self {
        Self {
            id: point.id,
            key: point.key.to_string(),
            name: point.name.to_string(),
            name_en: point
                .translator
                .as_ref()
                .map_or_else(|| point.name.to_string(), |t| t.en.to_string()),
            kind,
            writable,
            unit: point.unit.as_ref().map(ToString::to_string),
            words: point.words.clone(),
        }
    }
}

/// EMU 只读目录来自控制层的同一份点位定义；命令仍走站级控制入口。
pub fn emu(points: &[collector_control::emu::MonitorPoint]) -> Vec<PointDefinition> {
    use collector_control::emu::MonitorKind;
    points
        .iter()
        .map(|p| PointDefinition {
            id: p.id,
            key: p.meta.key.to_string(),
            name: p.meta.name.to_string(),
            name_en: p
                .meta
                .translator
                .as_ref()
                .map_or_else(|| p.meta.name.to_string(), |t| t.en.to_string()),
            kind: match p.kind {
                MonitorKind::Yc => "yc",
                MonitorKind::Yx => "yx",
            },
            writable: false,
            unit: p.meta.unit.as_ref().map(ToString::to_string),
            words: p.meta.words.clone(),
        })
        .collect()
}

fn modbus_access(
    kind: Option<&'static str>,
    register: collector_core::config::modbus_conf::RegisterType,
) -> (&'static str, bool) {
    use collector_core::config::modbus_conf::RegisterType;
    let kind = kind.unwrap_or("other");
    (
        kind,
        matches!(kind, "yk" | "yt")
            && matches!(
                register,
                RegisterType::Coils | RegisterType::HoldingRegisters
            ),
    )
}

pub fn build(devices: &HashMap<String, Device>) -> PointCatalog {
    devices
        .iter()
        .map(|(id, device)| {
            let mut points = Vec::new();
            match device.protocol_configs.as_ref() {
                Some(ProtocolConfigs::Modbus(configs)) => {
                    for p in configs.iter().filter(|p| p.enable) {
                        let (kind, writable) = modbus_access(p.telemetry_kind, p.register_type);
                        points.push(PointDefinition::new(
                            p.to_data_point(Val::U8(0)),
                            kind,
                            writable,
                        ));
                    }
                }
                Some(ProtocolConfigs::Iec104(configs)) => {
                    use collector_core::config::iec104_conf::PointKind::*;
                    for p in configs.iter().filter(|p| p.enable) {
                        let kind = match p.kind {
                            Yx => "yx",
                            Yc => "yc",
                            Yk | YkDouble => "yk",
                            _ => "yt",
                        };
                        points.push(PointDefinition::new(
                            p.to_data_point(Val::U8(0)),
                            kind,
                            !p.kind.is_monitor(),
                        ));
                    }
                }
                #[cfg(target_os = "linux")]
                Some(ProtocolConfigs::Iec61850(configs)) => {
                    use collector_core::config::iec61850_conf::PointKind::*;
                    for p in configs.points.iter().filter(|p| p.enable) {
                        let kind = match p.kind {
                            Yx => "yx",
                            Yc => "yc",
                            Yk => "yk",
                            Yt => "yt",
                            _ => "other",
                        };
                        points.push(PointDefinition::new(
                            p.to_data_point(Val::U8(0)),
                            kind,
                            p.kind.is_control(),
                        ));
                    }
                }
                #[cfg(target_os = "linux")]
                Some(ProtocolConfigs::GPIO(configs)) => {
                    use collector_core::config::gpio_conf::Direction;
                    for p in configs.iter().filter(|p| p.enable) {
                        let writable = p.direction == Direction::DO;
                        points.push(PointDefinition::new(
                            p.to_data_point(0),
                            if writable { "yk" } else { "yx" },
                            writable,
                        ));
                    }
                }
                Some(ProtocolConfigs::Dlt645(configs)) => {
                    for p in configs.iter().filter(|p| p.enable) {
                        points.push(PointDefinition::new(
                            p.to_data_point(Val::U8(0)),
                            "yc",
                            false,
                        ));
                    }
                }
                // CAN and dynamically published points have no authoritative four-remote type.
                // They remain visible under Other via the live stream; no write ability is inferred.
                _ => {}
            }
            points.sort_by_key(|p| p.id);
            (id.clone(), points)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use collector_core::config::modbus_conf::RegisterType::*;
    use collector_core::core::point::PointMeta;

    #[test]
    fn emu_readbacks_are_classified_without_write_access_or_fake_samples() {
        let config =
            serde_json::from_value(serde_json::json!({"version": 1, "units": []})).unwrap();
        let table = collector_control::emu::EmuTable::new(&config);
        let catalog = emu(&table.monitor_points());
        for (id, kind) in [
            (1701, "yc"),
            (6005, "yc"),
            (6101, "yx"),
            (7101, "yx"),
            (65535, "yx"),
        ] {
            assert_eq!(catalog.iter().find(|p| p.id == id).unwrap().kind, kind);
        }
        assert!(catalog.iter().all(|p| !p.writable));
        let json = serde_json::to_value(catalog).unwrap();
        assert!(
            json.as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("value").is_none() && p.get("quality").is_none())
        );
    }

    #[test]
    fn modbus_controls_require_both_declared_type_and_writable_register() {
        assert_eq!(modbus_access(Some("yk"), Coils), ("yk", true));
        assert_eq!(modbus_access(Some("yt"), HoldingRegisters), ("yt", true));
        assert_eq!(modbus_access(Some("yk"), DiscreteInputs), ("yk", false));
        assert_eq!(modbus_access(Some("yt"), InputRegisters), ("yt", false));
        assert_eq!(modbus_access(Some("yc"), HoldingRegisters), ("yc", false));
        assert_eq!(modbus_access(None, Coils), ("other", false));
    }

    #[test]
    fn iec104_catalog_includes_unsampled_controls_and_omits_disabled_points() {
        use collector_core::config::iec104_conf::{Iec104Config, PointKind};
        let configs = [
            PointKind::Yc,
            PointKind::Yx,
            PointKind::YkDouble,
            PointKind::YtShort,
            PointKind::Yk,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, kind)| Iec104Config {
            id: index as u32 + 1,
            key: format!("point{index}").into(),
            name: "点位".into(),
            ca: 1,
            ioa: index as i32 + 1,
            kind,
            scale: 1.0,
            offset: 0.0,
            unit: None,
            enable: index != 4,
            trans: None,
            status_words: None,
            warn_bits: None,
            level: None,
            select: false,
            meta: Default::default(),
        })
        .collect();
        let mut device: Device = serde_json::from_value(serde_json::json!({"config":{}})).unwrap();
        device.protocol_configs = Some(ProtocolConfigs::Iec104(configs));
        let catalog = build(&HashMap::from([("iec".into(), device)]));
        assert_eq!(
            catalog["iec"]
                .iter()
                .map(|p| (p.kind, p.writable))
                .collect::<Vec<_>>(),
            vec![("yc", false), ("yx", false), ("yk", true), ("yt", true)]
        );
    }

    #[tokio::test]
    async fn catalog_endpoint_serves_unsampled_controls_and_rejects_unknown_devices() {
        use crate::management::Management;
        use salvo::{
            Service,
            test::{ResponseExt, TestClient},
        };
        let point = DataPoint::new(9, Val::U8(0), PointMeta::new("close", "合闸").into_shared());
        let catalog = HashMap::from([(
            "catalog-test".into(),
            vec![PointDefinition::new(point, "yk", true)],
        )]);
        let management = Management::new(
            "/tmp/catalog-config.json".into(),
            "/tmp/scripts".into(),
            String::new(),
        )
        .unwrap()
        .with_point_catalog(catalog);
        let service = Service::new(crate::routes::root_router(Arc::new(management)));
        let mut response = TestClient::get("http://localhost/v1/devices/catalog-test/points")
            .send(&service)
            .await;
        assert_eq!(response.status_code, Some(salvo::http::StatusCode::OK));
        let json: serde_json::Value = response.take_json().await.unwrap();
        assert_eq!(json["data"][0]["id"], 9);
        assert_eq!(json["data"][0]["kind"], "yk");
        assert!(json["data"][0].get("value").is_none());
        let response =
            TestClient::get("http://localhost/v1/devices/nonexistent-catalog-test/points")
                .send(&service)
                .await;
        assert_eq!(
            response.status_code,
            Some(salvo::http::StatusCode::NOT_FOUND)
        );
        let mut response = TestClient::get("http://localhost/v1/devices")
            .send(&service)
            .await;
        let json: serde_json::Value = response.take_json().await.unwrap();
        assert!(
            json["data"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("catalog-test"))
        );
    }

    #[test]
    fn command_definition_has_no_fabricated_value_or_quality() {
        let point = DataPoint::new(9, Val::U8(0), PointMeta::new("close", "合闸").into_shared());
        let json = serde_json::to_value(PointDefinition::new(point, "yk", true)).unwrap();
        assert_eq!(json["kind"], "yk");
        assert_eq!(json["writable"], true);
        assert!(json.get("value").is_none());
        assert!(json.get("quality").is_none());
    }
}
