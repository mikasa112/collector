use std::time::Duration;

use collector_core::{
    center::data_center,
    core::point::{DataPoint, Quality, Val, Words},
};
use salvo::{
    Request, Response, handler,
    http::StatusError,
    prelude::WebSocketUpgrade,
    websocket::{Message, WebSocket},
};
use serde::{Deserialize, Serialize};
use tokio::time::{self, Instant};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DevQueryLang {
    En,
    Zh,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DevQueryParams {
    dev: String,
    lang: DevQueryLang,
}

#[handler]
pub async fn data_ws_handler(req: &mut Request, res: &mut Response) -> Result<(), StatusError> {
    let query = req
        .parse_queries::<DevQueryParams>()
        .map_err(|_| StatusError::bad_request())?;

    WebSocketUpgrade::new()
        .upgrade(req, res, move |mut ws| async move {
            handle_ws(&mut ws, query).await;
        })
        .await
}

#[derive(Debug, Clone, Serialize)]
struct Point<'a> {
    id: u32,
    key: &'a str,
    name: &'a str,
    value: &'a Val,
    #[serde(skip_serializing_if = "Option::is_none")]
    words: Option<&'a Words>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<&'a str>,
    /// 仅在非 Good 时输出，正常点位的 JSON 与此前一致。
    #[serde(skip_serializing_if = "is_good")]
    quality: Quality,
}

fn is_good(quality: &Quality) -> bool {
    quality.is_good()
}

impl<'a> Point<'a> {
    fn from_data_point(data_point: &'a DataPoint, lang: DevQueryLang) -> Self {
        let name = match lang {
            DevQueryLang::Zh => data_point.name.as_ref(),
            DevQueryLang::En => data_point
                .translator
                .as_ref()
                .map_or(data_point.name.as_ref(), |t| t.en.as_ref()),
        };
        Point {
            id: data_point.id,
            key: data_point.key.as_ref(),
            name,
            value: &data_point.value,
            words: data_point.words.as_deref(),
            unit: data_point.unit.as_deref(),
            quality: data_point.quality,
        }
    }
}

const PUSH_THROTTLE: Duration = Duration::from_millis(500);

#[cfg(test)]
mod metadata_tests {
    use super::*;
    use collector_core::core::point::{PointMeta, Translator};
    use std::sync::Arc;

    #[test]
    fn shared_metadata_preserves_websocket_json() {
        let meta = PointMeta {
            translator: Some(Arc::new(Translator {
                en: "Voltage".into(),
            })),
            words: Some(Arc::new(Words::try_from("0 停止|Stop").unwrap())),
            unit: Some("V".into()),
            ..PointMeta::new("voltage", "电压")
        };
        let point = DataPoint::new(1, Val::U16(230), meta.into_shared());
        for (lang, name) in [(DevQueryLang::Zh, "电压"), (DevQueryLang::En, "Voltage")] {
            let json = serde_json::to_value(Point::from_data_point(&point, lang)).unwrap();
            assert_eq!(
                json,
                serde_json::json!({
                    "id": 1, "key": "voltage", "name": name, "value": 230,
                    "words": {"0": {"zh": "停止", "en": "Stop"}}, "unit": "V"
                })
            );
        }
    }
}

async fn push_points(ws: &mut WebSocket, data: &[DataPoint], lang: DevQueryLang) -> bool {
    let points = data
        .iter()
        .map(|p| Point::from_data_point(p, lang))
        .collect::<Vec<_>>();
    if let Ok(json) = serde_json::to_string(&points) {
        return ws.send(Message::text(json)).await.is_ok();
    }
    true
}

async fn handle_ws(ws: &mut WebSocket, query: DevQueryParams) {
    let Some(mut rx) = data_center().subscribe(&query.dev) else {
        return;
    };

    // 建立连接后立即推送当前全量数据
    let initial = rx.borrow().clone();
    if !push_points(ws, &initial, query.lang).await {
        return;
    }

    let mut last_sent = Instant::now();
    let mut pending = false;

    loop {
        let deadline = last_sent + PUSH_THROTTLE;

        tokio::select! {
            result = rx.changed() => {
                if result.is_err() { break; }
                pending = true;
                // 抑制窗口已过：立即推送
                if Instant::now() >= deadline {
                    let data = rx.borrow().clone();
                    if !push_points(ws, &data, query.lang).await { break; }
                    last_sent = Instant::now();
                    pending = false;
                }
                // 否则等待下面的 sleep_until 分支到期后推送
            }

            // 抑制窗口到期，推送期间积压的最新值
            _ = time::sleep_until(deadline), if pending => {
                let data = rx.borrow().clone();
                if !push_points(ws, &data, query.lang).await { break; }
                last_sent = Instant::now();
                pending = false;
            }

            msg = ws.recv() => {
                match msg {
                    None => break,
                    Some(Ok(msg)) => {
                        if msg.is_close() { break; }
                        if msg.is_ping()
                            && ws.send(Message::pong(msg.as_bytes().to_vec())).await.is_err() {
                                break;
                            }
                    }
                    Some(Err(_)) => break,
                }
            }
        }
    }
}
