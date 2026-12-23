//! 前端本地开发用：只起 API/WS 服务并灌入几个假点位，不触碰任何硬件驱动、不读取 config/config.json。
//! 用法：cargo run -p collector-api --example dev_server
use std::collections::HashMap;

use collector_api::ApiApp;
use collector_core::center::data_center;
use collector_core::core::point::{DataPoint, PointMeta, Val, Word, Words};
use collector_core::shutdown::ShutdownManager;

fn main() {
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let mut word_map = HashMap::new();
        word_map.insert(
            0,
            Word {
                zh: "停止".into(),
                en: "Stop".into(),
            },
        );
        word_map.insert(
            1,
            Word {
                zh: "运行".into(),
                en: "Run".into(),
            },
        );
        let words = std::sync::Arc::new(Words(word_map));

        data_center().ingest(
            "demo",
            vec![
                DataPoint::new(
                    1,
                    Val::U8(1),
                    PointMeta {
                        words: Some(words.clone()),
                        ..PointMeta::new("run_state", "运行状态")
                    }
                    .into_shared(),
                ),
                DataPoint::new(
                    2,
                    Val::F64(398.5),
                    PointMeta {
                        unit: Some("V".into()),
                        ..PointMeta::new("voltage", "电压")
                    }
                    .into_shared(),
                ),
            ],
        );

        let shutdown = ShutdownManager::new();
        collector_core::command::commands().disable_control();
        let management = std::sync::Arc::new(
            collector_api::management::Management::new(
                "config/config.json".into(),
                "lua_scripts".into(),
                tokio::fs::read_to_string("config/config.json")
                    .await
                    .unwrap_or_default(),
            )
            .unwrap(),
        );
        ApiApp::new("127.0.0.1".to_string(), 9091, management)
            .start(shutdown)
            .await;
    });
}
