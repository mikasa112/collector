use std::path::{Path, PathBuf};

use salvo::{Router, serve_static::StaticDir};

/// Web assets live next to the active configuration, e.g. config/config.json -> config/web.
/// This deliberately serves only the generated subdirectory, never the config directory itself.
pub(crate) fn web_root(config: &Path) -> PathBuf {
    config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("web")
}

/// Read assets at request time; Rust builds do not require a frontend build.
/// The frontend uses hash navigation, so missing paths/assets should return 404, not HTML.
pub(crate) fn router(root: PathBuf) -> Router {
    let boundary = root.clone();
    Router::with_path("{**path}").get(
        StaticDir::new(root)
            .defaults("index.html")
            .auto_list(false)
            .include_dot_files(false)
            .exclude(move |path| {
                // Also prevent directory symlinks from exposing adjacent configuration files.
                match (boundary.canonicalize(), Path::new(path).canonicalize()) {
                    (Ok(root), Ok(file)) => !file.starts_with(root),
                    _ => true,
                }
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use salvo::{
        Service,
        http::StatusCode,
        test::{ResponseExt, TestClient},
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "collector-web-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(path.join("web/assets")).unwrap();
            std::fs::write(path.join("config.json"), "private-config").unwrap();
            std::fs::write(
                path.join("web/index.html"),
                "<html>external frontend</html>",
            )
            .unwrap();
            std::fs::write(path.join("web/assets/app.js"), "console.log('external')").unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn serves_external_assets_and_observes_updates() {
        let fixture = Fixture::new();
        let service = Service::new(router(web_root(&fixture.0.join("config.json"))));
        let mut response = TestClient::get("http://localhost/").send(&service).await;
        assert_eq!(response.status_code, Some(StatusCode::OK));
        assert!(
            response
                .take_string()
                .await
                .unwrap()
                .contains("external frontend")
        );
        let mut response = TestClient::get("http://localhost/assets/app.js")
            .send(&service)
            .await;
        assert_eq!(response.status_code, Some(StatusCode::OK));
        assert!(
            response.headers()["content-type"]
                .to_str()
                .unwrap()
                .contains("javascript")
        );
        assert!(response.take_string().await.unwrap().contains("external"));
        std::fs::write(
            fixture.0.join("web/index.html"),
            "updated without rebuilding Rust",
        )
        .unwrap();
        let mut response = TestClient::get("http://localhost/").send(&service).await;
        assert_eq!(
            response.take_string().await.unwrap(),
            "updated without rebuilding Rust"
        );
    }

    #[tokio::test]
    async fn missing_assets_and_private_paths_are_not_served() {
        let fixture = Fixture::new();
        let service = Service::new(router(fixture.0.join("web")));
        for path in [
            "/assets/missing.js",
            "/config.json",
            "/assets/",
            "/%2e%2e/config.json",
        ] {
            let response = TestClient::get(format!("http://localhost{path}"))
                .send(&service)
                .await;
            assert_eq!(response.status_code, Some(StatusCode::NOT_FOUND), "{path}");
        }
        let service = Service::new(router(fixture.0.join("not-built")));
        let response = TestClient::get("http://localhost/").send(&service).await;
        assert_eq!(response.status_code, Some(StatusCode::NOT_FOUND));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn directory_symlinks_cannot_escape_web_root() {
        let fixture = Fixture::new();
        std::os::unix::fs::symlink(&fixture.0, fixture.0.join("web/outside")).unwrap();
        let service = Service::new(router(fixture.0.join("web")));
        let response = TestClient::get("http://localhost/outside/config.json")
            .send(&service)
            .await;
        assert_eq!(response.status_code, Some(StatusCode::NOT_FOUND));
    }
}
