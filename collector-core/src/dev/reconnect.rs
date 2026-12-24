//! 各协议 runner 共用的重连控制：生命周期状态、指数退避、失败日志节流与恢复日志。
//!
//! 会话本身（读写循环）差异很大，仍由各 runner 自己实现；runner 只需在连接的各个阶段
//! 调用 [`Reconnector`] 的对应方法：
//!
//! ```text
//! loop {
//!     if rc.stop_requested() { 退出 }
//!     rc.connecting();
//!     match connect() {
//!         Ok(c)  => { rc.connected(); match session(c) { 停止 => 退出, 中断(e) => rc.session_lost(e) } }
//!         Err(e) => rc.connect_failed(e),
//!     }
//!     if rc.wait().await { 退出 }
//! }
//! ```

use std::fmt::Display;
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{self, Instant};
use tracing::{debug, info, warn};

use super::backoff::Backoff;
use super::{LifecycleState, state::SharedState};

/// 持续失败时，两条 WARN 之间的最小间隔；期间的失败只记 DEBUG。
const WARN_EVERY: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
pub(crate) struct ReconnectPolicy {
    pub(crate) base: Duration,
    pub(crate) max: Duration,
    /// 连接保持超过该时长才重置退避；为 0 时连上即重置。
    /// 用于对端"能连上但很快断开"的场景，避免退避被反复清零、退化成高频重连。
    pub(crate) stable_after: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            base: Duration::from_millis(500),
            max: Duration::from_secs(10),
            stable_after: Duration::ZERO,
        }
    }
}

impl ReconnectPolicy {
    pub(crate) fn stable_after(mut self, d: Duration) -> Self {
        self.stable_after = d;
        self
    }
}

pub(crate) struct Reconnector {
    id: String,
    /// 连接目标的可读描述，如 `127.0.0.1:502`、`/dev/ttyS1@9600`、`can0`。
    target: String,
    state: SharedState,
    stop_rx: watch::Receiver<bool>,
    policy: ReconnectPolicy,
    backoff: Backoff,
    /// 下一次 [`Self::wait`] 要等待的时长，在失败/中断时确定，以便写进日志。
    next_delay: Duration,
    /// 本轮离线开始的时间与已失败次数；连上后清空。
    offline_since: Option<Instant>,
    failures: u32,
    last_warn: Option<Instant>,
    connected_at: Option<Instant>,
}

impl Reconnector {
    pub(crate) fn new(
        id: &str,
        target: impl Into<String>,
        state: SharedState,
        stop_rx: &watch::Receiver<bool>,
        policy: ReconnectPolicy,
    ) -> Self {
        let mut stop_rx = stop_rx.clone();
        // 设备 start() 会先 send(false) 再克隆接收端，克隆出来的接收端带着一条
        // "未读变更"，不清掉的话第一次退避等待会被立即唤醒。
        stop_rx.mark_unchanged();
        Self {
            id: id.to_owned(),
            target: target.into(),
            state,
            stop_rx,
            policy,
            backoff: Backoff::new(policy.base, policy.max),
            next_delay: policy.base,
            offline_since: None,
            failures: 0,
            last_warn: None,
            connected_at: None,
        }
    }

    pub(crate) fn stop_requested(&self) -> bool {
        *self.stop_rx.borrow()
    }

    pub(crate) fn connecting(&self) {
        // 第一次连接照常记 INFO；离线重试期间的反复迁移只记 DEBUG。
        if self.offline_since.is_none() {
            self.state.store(&self.id, LifecycleState::Connecting);
        } else {
            self.state.store_quiet(&self.id, LifecycleState::Connecting);
        }
    }

    pub(crate) fn connect_failed(&mut self, err: impl Display) {
        self.state.store_quiet(&self.id, LifecycleState::Failed);
        let now = Instant::now();
        let since = *self.offline_since.get_or_insert(now);
        self.failures += 1;
        self.next_delay = self.backoff.next_delay();

        let loud = self
            .last_warn
            .is_none_or(|t| now.duration_since(t) >= WARN_EVERY);
        let delay = fmt_duration(self.next_delay);
        if self.failures == 1 {
            if loud {
                self.last_warn = Some(now);
                warn!(
                    "[{}] 连接 {} 失败, {} 后重试: {}",
                    self.id, self.target, delay, err
                );
            } else {
                debug!(
                    "[{}] 连接 {} 失败, {} 后重试: {}",
                    self.id, self.target, delay, err
                );
            }
            return;
        }
        let offline = fmt_duration(now.duration_since(since));
        if loud {
            self.last_warn = Some(now);
            warn!(
                "[{}] 连接 {} 仍然失败(第 {} 次, 已离线 {}), {} 后重试: {}",
                self.id, self.target, self.failures, offline, delay, err
            );
        } else {
            debug!(
                "[{}] 连接 {} 失败(第 {} 次, 已离线 {}), {} 后重试: {}",
                self.id, self.target, self.failures, offline, delay, err
            );
        }
    }

    pub(crate) fn connected(&mut self) {
        self.state.store(&self.id, LifecycleState::Connected);
        let now = Instant::now();
        if let Some(since) = self.offline_since.take() {
            info!(
                "[{}] 已恢复连接 {}, 离线 {}, 重试 {} 次",
                self.id,
                self.target,
                fmt_duration(now.duration_since(since)),
                self.failures
            );
        }
        self.failures = 0;
        self.last_warn = None;
        self.connected_at = Some(now);
        if self.policy.stable_after.is_zero() {
            self.backoff.reset();
        }
    }

    /// 已建立的连接中断（不是停止请求）。
    pub(crate) fn session_lost(&mut self, reason: impl Display) {
        self.state.store_quiet(&self.id, LifecycleState::Failed);
        let now = Instant::now();
        if let Some(at) = self.connected_at.take()
            && now.duration_since(at) >= self.policy.stable_after
        {
            self.backoff.reset();
        }
        self.next_delay = self.backoff.next_delay();
        self.offline_since = Some(now);
        self.failures = 0;
        self.last_warn = Some(now);
        warn!(
            "[{}] 与 {} 的连接中断, {} 后重连: {}",
            self.id,
            self.target,
            fmt_duration(self.next_delay),
            reason
        );
    }

    /// 等待退避时长。返回 true 表示等待期间收到了停止请求。
    ///
    /// 停止信号通道上的非停止变更（如重启时写入的 false）不会缩短等待。
    pub(crate) async fn wait(&mut self) -> bool {
        if self.stop_requested() {
            return true;
        }
        let sleep = time::sleep(self.next_delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => return false,
                changed = self.stop_rx.changed() => {
                    // 发送端被丢弃说明设备已注销，同样视为停止。
                    if changed.is_err() || *self.stop_rx.borrow_and_update() {
                        return true;
                    }
                }
            }
        }
    }
}

/// 串口连接目标，用于日志：`/dev/ttyS1 9600 8N1`。
pub(crate) fn serial_target(
    tty: &str,
    baudrate: u32,
    data_bits: u8,
    parity: &str,
    stop_bits: u8,
) -> String {
    let parity = match parity.to_ascii_uppercase().as_str() {
        "E" | "EVEN" => 'E',
        "O" | "ODD" => 'O',
        _ => 'N',
    };
    format!("{tty} {baudrate} {data_bits}{parity}{stop_bits}")
}

/// 面向日志的时长格式：`500ms`、`8s`、`2m5s`、`1h3m`。
pub(crate) fn fmt_duration(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    let s = d.as_secs();
    if s < 60 {
        if ms.is_multiple_of(1_000) {
            format!("{s}s")
        } else {
            format!("{:.1}s", d.as_secs_f64())
        }
    } else if s < 3_600 {
        format!("{}m{}s", s / 60, s % 60)
    } else {
        format!("{}h{}m", s / 3_600, (s % 3_600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reconnector(stop_rx: &watch::Receiver<bool>) -> Reconnector {
        Reconnector::new(
            "t",
            "127.0.0.1:1",
            SharedState::new(LifecycleState::Starting),
            stop_rx,
            ReconnectPolicy::default(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn first_wait_is_not_cut_short_by_restart_signal() {
        let (tx, rx) = watch::channel(false);
        // 模拟 start()：先 send(false) 再克隆接收端
        let _ = tx.send(false);
        let mut rc = reconnector(&rx);
        rc.connect_failed("refused");
        let start = Instant::now();
        assert!(!rc.wait().await);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
    }

    #[tokio::test(start_paused = true)]
    async fn non_stop_change_does_not_shorten_wait() {
        let (tx, rx) = watch::channel(false);
        let mut rc = reconnector(&rx);
        rc.connect_failed("refused");
        let start = Instant::now();
        let poke = tokio::spawn(async move {
            time::sleep(Duration::from_millis(100)).await;
            let _ = tx.send(false);
            tx
        });
        assert!(!rc.wait().await);
        assert_eq!(start.elapsed(), Duration::from_millis(500));
        drop(poke.await);
    }

    #[tokio::test(start_paused = true)]
    async fn stop_interrupts_wait() {
        let (tx, rx) = watch::channel(false);
        let mut rc = reconnector(&rx);
        rc.connect_failed("refused");
        rc.connect_failed("refused"); // 1s
        let start = Instant::now();
        tokio::spawn(async move {
            time::sleep(Duration::from_millis(200)).await;
            let _ = tx.send(true);
            time::sleep(Duration::from_secs(5)).await;
        });
        assert!(rc.wait().await);
        assert_eq!(start.elapsed(), Duration::from_millis(200));
    }

    #[tokio::test(start_paused = true)]
    async fn backoff_sequence_and_reset_on_connect() {
        let (_tx, rx) = watch::channel(false);
        let mut rc = reconnector(&rx);
        let mut seen = Vec::new();
        for _ in 0..7 {
            rc.connect_failed("refused");
            seen.push(rc.next_delay.as_millis());
        }
        assert_eq!(seen, [500, 1_000, 2_000, 4_000, 8_000, 10_000, 10_000]);
        rc.connected();
        rc.session_lost("closed");
        assert_eq!(rc.next_delay, Duration::from_millis(500));
    }

    #[tokio::test(start_paused = true)]
    async fn short_lived_session_keeps_backoff() {
        let (_tx, rx) = watch::channel(false);
        let policy = ReconnectPolicy::default().stable_after(Duration::from_secs(30));
        let mut rc = Reconnector::new(
            "t",
            "x",
            SharedState::new(LifecycleState::Starting),
            &rx,
            policy,
        );
        rc.connect_failed("e"); // 500ms
        rc.connect_failed("e"); // 1s
        rc.connected();
        time::advance(Duration::from_secs(1)).await;
        rc.session_lost("closed");
        assert_eq!(rc.next_delay, Duration::from_secs(2));
        rc.connected();
        time::advance(Duration::from_secs(30)).await;
        rc.session_lost("closed");
        assert_eq!(rc.next_delay, Duration::from_millis(500));
    }

    #[test]
    fn duration_format() {
        assert_eq!(fmt_duration(Duration::from_millis(500)), "500ms");
        assert_eq!(fmt_duration(Duration::from_secs(8)), "8s");
        assert_eq!(fmt_duration(Duration::from_millis(1_500)), "1.5s");
        assert_eq!(fmt_duration(Duration::from_secs(125)), "2m5s");
        assert_eq!(fmt_duration(Duration::from_secs(3_780)), "1h3m");
    }

    #[test]
    fn serial_target_format() {
        assert_eq!(
            serial_target("/dev/ttyS1", 9600, 8, "even", 1),
            "/dev/ttyS1 9600 8E1"
        );
        assert_eq!(
            serial_target("/dev/ttyS1", 2400, 8, "", 2),
            "/dev/ttyS1 2400 8N2"
        );
    }
}
