mod alarm;
mod data;
mod electricity;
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
    let v1 = Router::new()
        .path("v1")
        .hoop(crate::middleware::inject::InjectManagement(management))
        .push(user::router())
        .push(data::router())
        .push(alarm::router())
        .push(ws::router())
        .push(electricity::router())
        .push(field_binding::router())
        .push(project_info::router());
    #[cfg(target_os = "linux")]
    let v1 = v1.push(network::router());
    #[cfg(target_os = "linux")]
    let v1 = v1.push(system::router());
    let v1 = v1.push(Router::with_path("{**path}").goal(api_not_found));
    Router::new().push(v1).push(crate::static_files::router())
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
}
