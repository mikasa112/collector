mod alarm;
mod control;
mod data;
mod field_binding;
#[cfg(target_os = "linux")]
mod network;
mod project_info;
#[cfg(target_os = "linux")]
mod system;
mod user;
mod ws;

use salvo::Router;

pub(crate) fn root_router(management: std::sync::Arc<crate::management::Management>) -> Router {
    let web_root = crate::static_files::web_root(&management.config);
    let v1 = Router::new()
        .path("v1")
        .hoop(crate::middleware::inject::InjectManagement(management))
        .push(user::router())
        .push(data::router())
        .push(alarm::router())
        .push(ws::router())
        .push(control::router())
        .push(field_binding::router())
        .push(project_info::router());
    #[cfg(target_os = "linux")]
    let v1 = v1.push(network::router());
    #[cfg(target_os = "linux")]
    let v1 = v1.push(system::router());
    let v1 = v1.push(Router::with_path("{**path}").goal(api_not_found));
    Router::new().push(v1).push(crate::static_files::router(web_root))
}

/// Unknown API paths must not fall through to the frontend HTML page.
#[salvo::handler]
async fn api_not_found(res: &mut salvo::Response) {
    res.status_code(salvo::http::StatusCode::NOT_FOUND);
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn removed_endpoints_do_not_fall_back_to_frontend() {
        let management = std::sync::Arc::new(
            crate::management::Management::new(
                "unused.json".into(),
                "scripts".into(),
                String::new(),
            )
            .unwrap(),
        );
        let service = salvo::Service::new(super::root_router(management));
        for path in [
            "/v1/emu/soc_protect",
            "/v1/planned_curve/list",
            "/v1/electricity/arbitrage/preview",
            "/v1/electricity/price",
            "/v1/electricity/period",
            "/v1/history/pcs",
            "/v1/ws/home",
            "/v1/ws/history",
            "/v1/ws/eg25",
        ] {
            let response = salvo::test::TestClient::get(format!("http://localhost{path}"))
                .send(&service)
                .await;
            assert_eq!(
                response.status_code,
                Some(salvo::http::StatusCode::NOT_FOUND),
                "{path}"
            );
            let response = salvo::test::TestClient::post(format!("http://localhost{path}"))
                .send(&service)
                .await;
            assert_eq!(
                response.status_code,
                Some(salvo::http::StatusCode::NOT_FOUND),
                "{path}"
            );
        }
    }

    fn admin_token() -> String {
        use crate::middleware::auth::{JwtClaims, jwt_secret};
        let claims = JwtClaims {
            username: "tester".into(),
            role: "admin".into(),
            exp: chrono::Utc::now().timestamp() + 3600,
        };
        jsonwebtoken::encode(
            &jsonwebtoken::Header::default(),
            &claims,
            &jsonwebtoken::EncodingKey::from_secret(jwt_secret()),
        )
        .unwrap()
    }

    async fn control_service() -> (salvo::Service, tokio_util::sync::CancellationToken) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let store = collector_control::Store::open(pool).await.unwrap();
        let config: collector_control::ControlConfig = serde_json::from_value(serde_json::json!({
            "version": 1,
            "units": [{
                "id": "u1", "device": "d1",
                "capabilities": {"p_ctrl": true, "charge": true, "discharge": true},
                "points": {"p_actual": "p", "p_set": "pset", "fault": "f",
                           "p_max_dis": "pmd", "p_max_chg": "pmc"},
                "p_rated_kw": 100.0
            }]
        }))
        .unwrap();
        let center: &'static collector_core::center::DataCenter =
            Box::leak(Box::new(collector_core::center::DataCenter::new(1)));
        let token = tokio_util::sync::CancellationToken::new();
        let (handle, task) = collector_control::start(
            config,
            &["d1".to_string()].into(),
            center,
            store,
            token.clone(),
            None,
        )
        .await
        .unwrap();
        tokio::spawn(task);
        let management = std::sync::Arc::new(
            crate::management::Management::new(
                "unused.json".into(),
                "scripts".into(),
                String::new(),
            )
            .unwrap()
            .with_control(Some(handle)),
        );
        (salvo::Service::new(super::root_router(management)), token)
    }

    #[tokio::test]
    async fn emu_catalog_endpoint_uses_control_definitions() {
        use salvo::test::{ResponseExt, TestClient};
        let (service, token) = control_service().await;
        let mut response = TestClient::get("http://localhost/v1/devices/emu/points")
            .send(&service)
            .await;
        assert_eq!(response.status_code, Some(salvo::http::StatusCode::OK));
        let json: serde_json::Value = response.take_json().await.unwrap();
        let points = json["data"].as_array().unwrap();
        for (id, kind) in [(1013, "yc"), (3100, "yx"), (6005, "yc"), (7101, "yx")] {
            let point = points.iter().find(|p| p["id"] == id).unwrap();
            assert_eq!(point["kind"], kind);
            assert_eq!(point["writable"], false);
            assert!(point.get("value").is_none());
        }
        assert!(points.iter().all(|p| p["kind"] != "other"));
        token.cancel();
    }

    #[tokio::test]
    async fn control_endpoints_manage_tariff_and_curves() {
        use salvo::http::StatusCode;
        use salvo::test::{ResponseExt, TestClient};
        let (service, token) = control_service().await;
        let url = |p: &str| format!("http://localhost/v1/control{p}");
        let auth = format!("Bearer {}", admin_token());

        let tariff = serde_json::json!({
            "periods": [
                {"start": "00:00", "end": "08:00", "period_type": "valley"},
                {"start": "08:00", "end": "24:00", "period_type": "peak"}
            ],
            "prices": {"valley": 0.3, "peak": 1.1}
        });
        // 修改需要登录
        let r = TestClient::put(url("/tariff"))
            .json(&tariff)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::UNAUTHORIZED));
        let r = TestClient::put(url("/tariff"))
            .add_header("authorization", &auth, true)
            .json(&tariff)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::OK));
        let mut r = TestClient::get(url("/tariff")).send(&service).await;
        let body: serde_json::Value = r.take_json().await.unwrap();
        assert_eq!(body["data"]["periods"][1]["start"], "08:00");
        assert_eq!(body["data"]["prices"]["peak"], 1.1);

        // 时段未覆盖全天：400 并给出原因
        let mut bad = tariff.clone();
        bad["periods"][1]["end"] = "23:00".into();
        let mut r = TestClient::put(url("/tariff"))
            .add_header("authorization", &auth, true)
            .json(&bad)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::BAD_REQUEST));
        let body: serde_json::Value = r.take_json().await.unwrap();
        assert!(body.to_string().contains("23:00-24:00"), "{body}");

        let curve = serde_json::json!({
            "name": "工作日",
            "rule": {"kind": "weekdays", "days": [1, 2, 3, 4, 5]},
            "segments": [
                {"start": "00:00", "end": "12:00", "p_kw": 50.0},
                {"start": "12:00", "end": "24:00", "p_kw": -40.0}
            ]
        });
        let mut r = TestClient::post(url("/curves"))
            .add_header("authorization", &auth, true)
            .json(&curve)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::OK));
        let body: serde_json::Value = r.take_json().await.unwrap();
        let id = body["data"]["id"].as_u64().unwrap();

        let mut updated = curve.clone();
        updated["segments"][0]["p_kw"] = 60.0.into();
        let r = TestClient::put(url(&format!("/curves/{id}")))
            .add_header("authorization", &auth, true)
            .json(&updated)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::OK));
        let mut r = TestClient::get(url("/curves")).send(&service).await;
        let body: serde_json::Value = r.take_json().await.unwrap();
        assert_eq!(body["data"][0]["segments"][0]["p_kw"], 60.0);
        assert_eq!(body["total"], 1);

        let r = TestClient::delete(url("/curves/999"))
            .add_header("authorization", &auth, true)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::NOT_FOUND));
        let r = TestClient::delete(url(&format!("/curves/{id}")))
            .add_header("authorization", &auth, true)
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::OK));

        // 事件：控制层启动事件异步写库，稍等片刻
        let mut found = false;
        for _ in 0..50 {
            let mut r = TestClient::get(url("/events?limit=10&kind=system"))
                .send(&service)
                .await;
            assert_eq!(r.status_code, Some(StatusCode::OK));
            let body: serde_json::Value = r.take_json().await.unwrap();
            if body["data"].as_array().is_some_and(|a| {
                a.iter()
                    .any(|e| e["message"].as_str().unwrap().contains("启动"))
            }) {
                found = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(found, "启动事件可查询");
        let r = TestClient::get(url("/events?kind=bogus"))
            .send(&service)
            .await;
        assert_eq!(r.status_code, Some(StatusCode::BAD_REQUEST));

        let mut r = TestClient::get(url("/status")).send(&service).await;
        let body: serde_json::Value = r.take_json().await.unwrap();
        assert_eq!(body["data"]["ready"], true);
        assert_eq!(body["data"]["units"][0]["id"], "u1");
        token.cancel();
    }

    #[tokio::test]
    async fn control_endpoints_report_unavailable_when_disabled() {
        let management = std::sync::Arc::new(
            crate::management::Management::new(
                "unused.json".into(),
                "scripts".into(),
                String::new(),
            )
            .unwrap(),
        );
        let service = salvo::Service::new(super::root_router(management));
        for path in [
            "/v1/control/status",
            "/v1/control/tariff",
            "/v1/control/curves",
        ] {
            let r = salvo::test::TestClient::get(format!("http://localhost{path}"))
                .send(&service)
                .await;
            assert_eq!(
                r.status_code,
                Some(salvo::http::StatusCode::SERVICE_UNAVAILABLE),
                "{path}"
            );
        }
    }
}
