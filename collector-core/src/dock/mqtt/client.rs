use std::{collections::HashSet, time::Duration};

use bytes::Bytes;
use rumqttc::{AsyncClient, ClientError, Event, EventLoop, MqttOptions, Packet, QoS};
use tokio::{
    select,
    sync::{Mutex, watch},
    task::JoinHandle,
    time,
};
use tracing::{error, info, warn};

use crate::{
    center::data_center,
    config::{MqttRoute, Project, config_provider::config_provider},
    core::point::{DownDataPoint, Val},
    dock::mqtt::MqttOverrideStore,
};

#[derive(Debug, thiserror::Error)]
pub enum MqttClientError {
    #[error("Client error: {0}")]
    ClientError(#[from] ClientError),
}

#[derive(Debug, thiserror::Error)]
enum MqttReceiveError {
    #[error("invalid mqtt payload: {0}")]
    Payload(#[from] serde_json::Error),
    #[error("invalid mqtt payload type")]
    PayloadType,
    #[error("invalid mqtt topic: {0}")]
    Topic(String),
}

pub struct MqttClient {
    client: AsyncClient,
    watch_tx: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    pub override_store: MqttOverrideStore,
}

struct MqttClientConf {
    mqtt_host: String,
    mqtt_port: u16,
    mqtt_username: String,
    mqtt_password: String,
    mqtt_yt: String,
    mqtt_yk: String,
    mqtt_routes: Vec<MqttRoute>,
}

impl MqttClient {
    pub fn from_project(project: &mut Project) -> Result<Option<Self>, MqttClientError> {
        let mqtt = &config_provider().program().mqtt;
        if !mqtt.enable {
            return Ok(None);
        }
        let conf = MqttClientConf {
            mqtt_host: mqtt.mqtt_host.clone(),
            mqtt_port: mqtt.mqtt_port,
            mqtt_username: mqtt.mqtt_username.clone(),
            mqtt_password: mqtt.mqtt_password.clone(),
            mqtt_yt: mqtt.mqtt_yt.clone(),
            mqtt_yk: mqtt.mqtt_yk.clone(),
            mqtt_routes: project.mqtt_routes.take().unwrap_or_default(),
        };
        Self::new(conf).map(Some)
    }

    fn new(conf: MqttClientConf) -> Result<Self, MqttClientError> {
        let MqttClientConf {
            mqtt_host,
            mqtt_port,
            mqtt_username,
            mqtt_password,
            mqtt_yt,
            mqtt_yk,
            mqtt_routes,
        } = conf;
        let mut mqttoptions = MqttOptions::new("collector", mqtt_host.as_str(), mqtt_port);
        mqttoptions.set_credentials(mqtt_username.as_str(), mqtt_password.as_str());
        mqttoptions.set_keep_alive(Duration::from_secs(5));
        let (watch_tx, watch_rx) = watch::channel(false);
        let (client, eventloop) = AsyncClient::new(mqttoptions, 10);
        let override_store = MqttOverrideStore::new();
        let event_task = tokio::spawn(receiver(
            mqtt_yt,
            mqtt_yk,
            client.clone(),
            watch_rx,
            eventloop,
        ));
        let publish_task = tokio::spawn(publisher(
            watch_tx.subscribe(),
            client.clone(),
            mqtt_routes.clone(),
            override_store.clone(),
        ));
        Ok(Self {
            client,
            watch_tx,
            tasks: Mutex::new(vec![event_task, publish_task]),
            override_store,
        })
    }

    pub async fn stop(&self) -> Result<(), MqttClientError> {
        let _ = self.watch_tx.send(true);
        // The request queue can be full while the broker is disconnected.
        if !matches!(
            time::timeout(Duration::from_secs(1), self.client.disconnect()).await,
            Ok(Ok(()))
        ) {
            warn!("Could not enqueue MQTT disconnect request");
        }
        let mut task_guard = self.tasks.lock().await;
        for mut handle in task_guard.drain(..) {
            tokio::select! {
                _ = time::sleep(Duration::from_secs(3)) => {
                    handle.abort();
                    let _ = handle.await;
                }
                _ = &mut handle => {}
            }
        }
        info!("MQTT Client Disconnected");
        Ok(())
    }
}

async fn publisher(
    mut publish_stop_rx: watch::Receiver<bool>,
    client: AsyncClient,
    publish_routes: Vec<MqttRoute>,
    override_store: MqttOverrideStore,
) {
    let mut ticker = time::interval(Duration::from_secs(1));
    let mut failed_topics = HashSet::new();
    loop {
        select! {
            changed = publish_stop_rx.changed() => {
                match changed {
                    Ok(()) if *publish_stop_rx.borrow() => break,
                    Ok(()) => {}
                    Err(_) => break,
                }
            }
            _ = ticker.tick() => {
                publish_routes_task(&client, &publish_routes, &override_store, &mut failed_topics)
                    .await;
            }
        }
    }
}

async fn receiver(
    mqtt_yt: String,
    mqtt_yk: String,
    event_client: AsyncClient,
    mut watch_rx: watch::Receiver<bool>,
    mut eventloop: EventLoop,
) {
    let mut last_error_log: Option<time::Instant> = None;
    let mut subscriptions = tokio::task::JoinSet::new();
    loop {
        select! {
            _ = subscriptions.join_next(), if !subscriptions.is_empty() => {}
            changed = watch_rx.changed() => {
                match changed {
                    Ok(()) if *watch_rx.borrow() => break,
                    Ok(()) => {}
                    Err(_) => break,
                }
            }
            event = eventloop.poll() => {
                match event {
                    Ok(Event::Incoming(Packet::ConnAck(_))) => {
                        last_error_log = None;
                        // Do not block polling while waiting for space in the request queue.
                        let client = event_client.clone();
                        let topics = [mqtt_yt.clone(), mqtt_yk.clone()];
                        subscriptions.spawn(async move {
                            for (index, topic) in topics.iter().enumerate() {
                                if topic.is_empty() || (index == 1 && topic == &topics[0]) {
                                    continue;
                                }
                                if let Err(e) = client.subscribe(topic, QoS::AtLeastOnce).await {
                                    error!("mqtt subscribe error for topic {}: {}", topic, e);
                                }
                            }
                        });
                    }
                    Ok(Event::Incoming(Packet::Publish(p))) => {
                        if let Err(e) = handle_incoming_publish(
                            p.topic.as_str(),
                            &p.payload,
                        ).await {
                            error!("mqtt receive error: {}", e);
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        if last_error_log.is_none_or(|last| last.elapsed() >= Duration::from_secs(60)) {
                            error!("mqtt error: {:?}; retrying", e);
                            last_error_log = Some(time::Instant::now());
                        }
                        select! {
                            _ = time::sleep(Duration::from_secs(5)) => {}
                            changed = watch_rx.changed() => {
                                if changed.is_err() || *watch_rx.borrow() { break; }
                            }
                        }
                    }
                }
            }
        }
    }
    subscriptions.abort_all();
    while subscriptions.join_next().await.is_some() {}
}

async fn handle_incoming_publish(topic: &str, payload: &Bytes) -> Result<(), MqttReceiveError> {
    let text = std::str::from_utf8(payload.as_ref()).unwrap_or_default();
    let raw: serde_json::Value = serde_json::from_str(text)?;
    let device_id = parse_device_id_from_topic(topic)?;
    let points = parse_downlink_payload(raw)?;
    if points.is_empty() {
        return Ok(());
    }
    let commands = points
        .into_iter()
        .map(|point| crate::command::Command {
            device: device_id.clone(),
            point,
        })
        .collect();
    match crate::command::commands().submit(data_center(), crate::command::Origin::Mqtt, commands) {
        Ok(receipt) => {
            for item in receipt.items {
                if let Some(error) = item.error {
                    error!("MQTT command {} rejected: {}", item.id, error);
                }
            }
        }
        Err(error) => error!("MQTT command rejected: {}", error),
    }

    Ok(())
}

fn parse_device_id_from_topic(topic: &str) -> Result<String, MqttReceiveError> {
    let segments: Vec<&str> = topic.split('/').filter(|s| !s.is_empty()).collect();
    let len = segments.len();
    if len < 3 {
        return Err(MqttReceiveError::Topic(topic.to_owned()));
    }
    let mut prefix = segments[len - 3];
    // 这里是鸿合项目使用的
    if prefix == "bank" {
        prefix = "bcu";
    }
    let index: u32 = segments[len - 2]
        .parse()
        .map_err(|_| MqttReceiveError::Topic(topic.to_owned()))?;
    Ok(format!("{}{}", prefix, index + 1))
}

fn parse_downlink_payload(raw: serde_json::Value) -> Result<Vec<DownDataPoint>, MqttReceiveError> {
    let raw_object = match raw {
        serde_json::Value::Object(map) => map,
        _ => return Err(MqttReceiveError::PayloadType),
    };
    let mut points = Vec::with_capacity(raw_object.len());
    for (k, v) in raw_object {
        let value = json_to_val(v).ok_or(MqttReceiveError::PayloadType)?;
        let point = if let Ok(id) = k.parse::<u32>() {
            DownDataPoint::by_id(id, value)
        } else {
            DownDataPoint::by_key(k, value)
        };
        points.push(point);
    }
    Ok(points)
}

fn json_to_val(value: serde_json::Value) -> Option<Val> {
    match value {
        serde_json::Value::Bool(v) => Some(Val::U8(if v { 1 } else { 0 })),
        serde_json::Value::Number(v) => {
            if let Some(n) = v.as_u64() {
                Some(u64_to_val(n))
            } else if let Some(n) = v.as_i64() {
                Some(i64_to_val(n))
            } else {
                v.as_f64().map(Val::F64)
            }
        }
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(json_to_val)
            .collect::<Option<Vec<_>>>()
            .map(Val::List),
        serde_json::Value::Null => None,
        serde_json::Value::String(v) => v.parse::<f64>().ok().map(Val::F64),
        serde_json::Value::Object(_) => None,
    }
}

fn u64_to_val(value: u64) -> Val {
    if let Ok(v) = u8::try_from(value) {
        Val::U8(v)
    } else if let Ok(v) = u16::try_from(value) {
        Val::U16(v)
    } else if let Ok(v) = u32::try_from(value) {
        Val::U32(v)
    } else {
        Val::F64(value as f64)
    }
}

fn i64_to_val(value: i64) -> Val {
    if let Ok(v) = i8::try_from(value) {
        Val::I8(v)
    } else if let Ok(v) = i16::try_from(value) {
        Val::I16(v)
    } else if let Ok(v) = i32::try_from(value) {
        Val::I32(v)
    } else {
        Val::F64(value as f64)
    }
}

async fn publish_routes_task(
    client: &AsyncClient,
    routes: &[MqttRoute],
    override_store: &MqttOverrideStore,
    failed_topics: &mut HashSet<String>,
) {
    for route in routes {
        for rule in &route.rules {
            // 优先使用 Lua 覆盖值
            let payload = if let Some(override_val) = override_store.get(&rule.topic) {
                serde_json::to_vec(&override_val).ok()
            } else {
                let points = data_center().read_many(route.device_id.as_str(), &rule.point_ids);
                let mut map = serde_json::Map::with_capacity(points.len());
                for point in points {
                    if let Ok(value) = serde_json::to_value(&point.value) {
                        map.insert(point.id.to_string(), value);
                    }
                }
                if map.is_empty() {
                    None
                } else {
                    serde_json::to_vec(&map).ok()
                }
            };
            if let Some(data) = payload {
                let result = client
                    .publish(rule.topic.as_str(), QoS::AtLeastOnce, false, data)
                    .await;
                if let Err(e) = result {
                    if failed_topics.insert(rule.topic.clone()) {
                        error!("MQTT push error for topic {}: {}", rule.topic, e);
                    }
                } else {
                    failed_topics.remove(&rule.topic);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_device_id_from_topic, parse_downlink_payload};

    #[test]
    fn parses_device_id_from_three_segment_topic() {
        assert_eq!(parse_device_id_from_topic("/pcs/0/yt").unwrap(), "pcs1");
    }

    #[test]
    fn parses_device_id_from_four_segment_topic() {
        assert_eq!(parse_device_id_from_topic("/asw/pcs/0/yt").unwrap(), "pcs1");
    }

    #[test]
    fn parses_direct_point_map_payload() {
        let raw = serde_json::json!({
            "1": 12.3,
            "2": 4
        });
        let points = parse_downlink_payload(raw).unwrap();

        assert_eq!(points.len(), 2);
    }
}
