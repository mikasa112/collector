use tokio::signal;
use tokio_util::sync::CancellationToken;
use tracing::info;

type ServiceTasks = std::sync::Arc<std::sync::Mutex<Vec<(String, tokio::task::JoinHandle<()>)>>>;

/// 统一的优雅关闭管理器
#[derive(Clone)]
pub struct ShutdownManager {
    token: CancellationToken,
    tasks: ServiceTasks,
}

impl ShutdownManager {
    /// 创建新的关闭管理器
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            tasks: Default::default(),
        }
    }

    /// 获取取消令牌（用于传递给子任务）
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// 创建子令牌（父令牌取消时，子令牌自动取消）
    pub fn child_token(&self) -> CancellationToken {
        self.token.child_token()
    }

    /// 监听系统关闭信号并触发取消
    pub async fn listen_shutdown_signal(self) {
        let ctrl_c = async {
            signal::ctrl_c()
                .await
                .expect("failed to install Ctrl+C handler");
        };

        #[cfg(unix)]
        let terminate = async {
            signal::unix::signal(signal::unix::SignalKind::terminate())
                .expect("failed to install SIGTERM handler")
                .recv()
                .await;
        };

        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();

        tokio::select! {
            _ = ctrl_c => {
                info!("收到 Ctrl+C 信号，开始优雅关闭...");
            }
            _ = terminate => {
                info!("收到 SIGTERM 信号，开始优雅关闭...");
            }
        }

        self.token.cancel();
    }

    /// 等待关闭信号
    pub async fn wait_for_shutdown(&self) {
        self.token.cancelled().await;
    }

    /// 检查是否已收到关闭信号
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// Track a long-lived service. Unexpected completion/panic initiates application shutdown.
    pub fn spawn(
        &self,
        name: impl Into<String>,
        future: impl std::future::Future<Output = ()> + Send + 'static,
    ) {
        let name = name.into();
        let guard = ServiceGuard {
            name: name.clone(),
            token: self.token.clone(),
        };
        let task = tokio::spawn(async move {
            let _guard = guard;
            future.await;
        });
        self.tasks.lock().unwrap().push((name, task));
    }

    /// Call before closing dependencies. All services share one shutdown deadline.
    pub async fn join(&self, timeout: std::time::Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
            if tasks.is_empty() {
                break;
            }
            for (name, mut task) in tasks {
                match tokio::time::timeout_at(deadline, &mut task).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::error!(%name, %error, "service failed"),
                    Err(_) => {
                        tracing::error!(%name, "shutdown deadline exceeded; aborting service");
                        task.abort();
                        let _ = task.await;
                    }
                }
            }
        }
    }
}

struct ServiceGuard {
    name: String,
    token: CancellationToken,
}
impl Drop for ServiceGuard {
    fn drop(&mut self) {
        if !self.token.is_cancelled() {
            tracing::error!(service = %self.name, "service exited before shutdown");
            self.token.cancel();
        }
    }
}

impl Default for ShutdownManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn shutdown_waits_for_cleanup() {
        let manager = ShutdownManager::new();
        let token = manager.token();
        let cleaned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = cleaned.clone();
        manager.spawn("cleanup", async move {
            token.cancelled().await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        manager.cancel();
        manager.join(std::time::Duration::from_secs(1)).await;
        assert!(cleaned.load(std::sync::atomic::Ordering::SeqCst));
    }
    #[tokio::test]
    async fn failed_service_initiates_shutdown() {
        let manager = ShutdownManager::new();
        manager.spawn("failure", async { panic!("service failed") });
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            manager.wait_for_shutdown(),
        )
        .await
        .unwrap();
        manager.join(std::time::Duration::from_secs(1)).await;
    }
}
