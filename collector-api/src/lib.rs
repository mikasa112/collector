use collector_core::shutdown::ShutdownManager;
use salvo::{Listener, Server, conn::TcpListener};
use tracing::{debug, info};

use crate::routes::root_router;

pub(crate) mod application;
pub mod bootstrap;
pub(crate) mod core;
pub(crate) mod dao;
pub(crate) mod handlers;
pub mod management;
pub mod point_catalog;
pub(crate) mod middleware;
pub(crate) mod models;
pub(crate) mod routes;
pub(crate) mod services;
pub(crate) mod static_files;

pub struct ApiApp {
    ip: String,
    port: u16,
    management: std::sync::Arc<management::Management>,
}

impl ApiApp {
    pub fn new(ip: String, port: u16, management: std::sync::Arc<management::Management>) -> Self {
        Self {
            ip,
            port,
            management,
        }
    }

    pub async fn start(self, shutdown: ShutdownManager) {
        let addr = format!("{}:{}", self.ip, self.port);
        let acceptor = TcpListener::new((self.ip, self.port)).bind().await;
        info!("API 服务已监听 http://{}", addr);
        let server = Server::new(acceptor);
        let handle = server.handle();
        // 在后台任务中等待关闭信号
        let shutdown_handle = handle.clone();
        let stop_task = tokio::spawn(async move {
            shutdown.wait_for_shutdown().await;
            debug!("API 服务器收到关闭信号，开始优雅关闭");
            shutdown_handle.stop_graceful(None);
        });

        server.serve(root_router(self.management)).await;
        stop_task.abort();
        let _ = stop_task.await;
        info!("API 服务器已关闭");
    }
}
