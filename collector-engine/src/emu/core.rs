use std::{sync::Arc, time::Duration};

use crate::{
    emu::{
        FIELDS, POWER_GUARD_FIELDS, TMS_FIELDS, TOTAL_P_SET,
        cmd::{self, Command},
        coordinator, emu_runtime, fault,
        guard_runtime::PowerGuardRuntime,
        planned_curve,
        power_guard::{
            AntiBackflowPolicy, DemandGuardPolicy, EmuPolicy, PcsPowerSource, PowerDispatchGuard,
        },
        taos, tms,
    },
    strategy::{Schedule, Strategy},
};
use collector_core::{
    center::{DataCenterError, data_center},
    config::config_provider::config_provider,
    core::point::DownDataPoint,
    dev::{DeviceError, Executable, Identifiable, Lifecycle, LifecycleState, state::SharedState},
    runtime::core::get_runtime,
    utils::database::get_database,
};
use parking_lot::Mutex;
use tokio::{
    sync::{Mutex as AsyncMutex, watch},
    task::JoinHandle,
    time,
};

pub struct Emu {
    id: String,
    state: SharedState,
    pub commands: Arc<AsyncMutex<Vec<Box<dyn Command>>>>,
    strategies: Arc<AsyncMutex<Vec<Box<dyn Strategy>>>>,
    stop_tx: watch::Sender<bool>,
    stop_rx: watch::Receiver<bool>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl Emu {
    pub async fn new() -> Self {
        let commands: Arc<AsyncMutex<Vec<Box<dyn Command>>>> =
            Arc::new(AsyncMutex::new(vec![Box::new(cmd::EmuPower::new())]));
        let pool = get_database().expect("[engine] 数据库初始化失败");
        // 有功功率下发前的限制策略，只在 EMU 被实际启用（即本构造函数被调用）时才
        // 注册进 DataCenter；未启用 EMU 的部署完全不会触碰这里的钳位逻辑。
        let guard_cfg = &get_runtime()
            .await
            .expect("[engine] 运行时初始化失败")
            .emu_runtime
            .power_guard;
        let switches = &config_provider().program().emu.strategies;
        let coord_sign = config_provider()
            .program()
            .emu
            .coordinator
            .positive_is_discharge
            .unwrap_or(false);
        // 协调控制开启时，防逆流/需量保护读取的 PCS 实际功率改为总有功实测（点位 20）
        let pcs_source = if switches.coordinator {
            PcsPowerSource::Coordinator {
                positive_is_discharge: coord_sign,
            }
        } else {
            PcsPowerSource::Field
        };
        // 协调控制模式下钳制作用在总有功设定上，钳制后再由协调控制分配给各成员
        let mut power_guard = if switches.coordinator {
            PowerDispatchGuard::new_for_point("emu", &TOTAL_P_SET, coord_sign)
        } else {
            PowerDispatchGuard::new("pcs_active_power")
        };
        // EmuPolicy 按 SOC 许可钳位，是硬约束，随 SOC 保护开关注册
        // 协调控制由成员区间实施硬约束，不能用上一轮系统许可钳掉新的总目标。
        if switches.soc_protect && !switches.coordinator {
            power_guard.register(Box::new(EmuPolicy));
        }
        if switches.power_guard {
            power_guard.register(Box::new(
                AntiBackflowPolicy::new(guard_cfg).with_source(pcs_source),
            ));
            power_guard.register(Box::new(
                DemandGuardPolicy::new(guard_cfg).with_source(pcs_source),
            ));
        }
        let power_guard = Arc::new(power_guard);

        // EMU 运行时、故障诊断始终启用；其余按 program.emu.strategies 决定，默认关闭
        let snapshot: coordinator::SharedSnapshot = Arc::default();
        let mut list: Vec<Box<dyn Strategy>> = vec![
            Box::new(emu_runtime::EmuRuntime::new(
                switches.soc_protect,
                switches.coordinator,
                snapshot.clone(),
            )),
            Box::new(fault::FaultDiagnosis::new(pool.clone())),
        ];
        if switches.tms {
            list.push(Box::new(tms::Tms::new()));
        }
        if switches.planned_curve {
            list.push(Box::new(planned_curve::PlannedCurve::new(
                pool.clone(),
                switches.coordinator,
            )));
        }
        if switches.taos_writer {
            list.push(Box::new(taos::TaosWriter::new()));
        }
        if switches.coordinator {
            let cfg = &config_provider().program().emu.coordinator;
            let mut coord = coordinator::Coordinator::new(cfg)
                .unwrap_or_else(|e| panic!("[engine] 协调控制配置错误: {e}"));
            coord.snapshot = snapshot;
            list.push(Box::new(coord));
        }
        if switches.power_guard {
            list.push(Box::new(PowerGuardRuntime::new(
                power_guard.clone(),
                guard_cfg,
            )));
        }
        tracing::info!(
            "[engine] EMU 策略: {}",
            list.iter().map(|s| s.name()).collect::<Vec<_>>().join("、")
        );
        let strategies: Arc<AsyncMutex<Vec<Box<dyn Strategy>>>> = Arc::new(AsyncMutex::new(list));
        // 统一注入 EMU 集中声明的字段清单，再让各策略补充注入自己独有的字段
        collector_core::field::field_registry().register(FIELDS);
        if switches.tms {
            collector_core::field::field_registry().register(TMS_FIELDS);
        }
        if switches.power_guard {
            collector_core::field::field_registry().register(POWER_GUARD_FIELDS);
            // 协调控制开启时，防逆流/需量保护改读协调控制的总有功实测（点位 20），
            // 在 power_guard::read_pcs_power 里特判，不需要额外注册字段
        }
        {
            let list = strategies.lock().await;
            for s in list.iter() {
                collector_core::field::field_registry().register(s.fields());
            }
        }
        if let Err(err) = collector_core::field::field_registry().reload(&pool).await {
            tracing::warn!("[engine] 字段绑定覆盖表加载失败: {}", err);
        }

        data_center().register_dispatch_interceptor(power_guard);

        let state = SharedState::new(LifecycleState::New);
        let (stop_tx, stop_rx) = watch::channel(false);
        Self {
            id: String::from("emu"),
            state,
            commands,
            strategies,
            stop_tx,
            stop_rx,
            handles: Mutex::new(Vec::new()),
        }
    }

    fn load_state(&self) -> LifecycleState {
        self.state.load()
    }

    fn cas_state(&self, from: LifecycleState, to: LifecycleState) -> bool {
        self.state.cas(from, to)
    }

    fn store_state(&self, to: LifecycleState) {
        self.state.store(&self.id, to);
    }
}

#[async_trait::async_trait]
impl Lifecycle for Emu {
    fn init(&self) -> Result<(), DeviceError> {
        if !self.cas_state(LifecycleState::New, LifecycleState::Initializing) {
            return Ok(());
        }
        self.store_state(LifecycleState::Ready);
        Ok(())
    }

    async fn start(&mut self) -> Result<(), DeviceError> {
        //尝试将状态改为启动中，如果失败则不动作
        let ok = self.cas_state(LifecycleState::Ready, LifecycleState::Starting)
            || self.cas_state(LifecycleState::Stopped, LifecycleState::Starting);
        if !ok {
            return Ok(());
        }
        let (tx, rx) = tokio::sync::mpsc::channel::<Vec<DownDataPoint>>(16);
        //将设备注册到消息中心
        match data_center().attach_downlink(&self.id, tx.clone()) {
            Ok(()) => {}
            Err(DataCenterError::DevHasRegister(_)) => {
                data_center().detach_downlink(&self.id);
                if let Err(err) = data_center().attach_downlink(&self.id, tx) {
                    tracing::warn!("[{}] 重新注册数据中心失败: {}", self.id, err);
                    self.store_state(LifecycleState::Failed);
                    return Ok(());
                }
            }
            Err(err) => {
                tracing::warn!("[{}] 重新注册数据中心失败: {}", self.id, err);
                self.store_state(LifecycleState::Failed);
                return Ok(());
            }
        }
        //复位停止信号，避免上一次 stop() 的信号影响本次启动
        let _ = self.stop_tx.send(false);
        //策略保留在共享容器中（而非取出所有权），这样下行点位才能通过同一个容器路由到策略
        let strategy_count = self.strategies.lock().await.len();
        let mut handles: Vec<_> = (0..strategy_count)
            .map(|idx| {
                let strategies = self.strategies.clone();
                let stop_rx = self.stop_rx.clone();
                tokio::spawn(run_strategy(strategies, idx, stop_rx))
            })
            .collect();
        let commands_clone = self.commands.clone();
        let strategies_clone = self.strategies.clone();
        handles.push(tokio::spawn(run_downlink(
            rx,
            commands_clone,
            strategies_clone,
            self.stop_rx.clone(),
        )));
        *self.handles.lock() = handles;
        self.store_state(LifecycleState::Running);
        Ok(())
    }

    async fn stop(&self) -> Result<(), DeviceError> {
        let _ = self.stop_tx.send(true);
        let cur = self.load_state();
        match cur {
            LifecycleState::Stopped => return Ok(()),
            LifecycleState::New | LifecycleState::Ready => {
                self.store_state(LifecycleState::Stopped);
                data_center().detach_downlink(&self.id);
                return Ok(());
            }
            LifecycleState::Stopping => {}
            _ => {
                let _ = self.cas_state(cur, LifecycleState::Stopping);
            }
        }
        //注销设备
        data_center().detach_downlink(&self.id);
        let handles: Vec<JoinHandle<()>> = {
            let mut handles = self.handles.lock();
            handles.drain(..).collect()
        };
        for mut handle in handles {
            tokio::select! {
                _ = time::sleep(Duration::from_secs(3)) => {
                    handle.abort();
                }
                _ = &mut handle => {}
            }
        }
        self.store_state(LifecycleState::Stopped);
        Ok(())
    }

    fn state(&self) -> LifecycleState {
        self.load_state()
    }
}

impl Identifiable for Emu {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Executable for Emu {}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    loop {
        if *stop_rx.borrow() {
            return;
        }
        if stop_rx.changed().await.is_err() {
            return;
        }
    }
}

async fn run_downlink(
    mut rx: tokio::sync::mpsc::Receiver<Vec<DownDataPoint>>,
    commands: Arc<AsyncMutex<Vec<Box<dyn Command>>>>,
    strategies: Arc<AsyncMutex<Vec<Box<dyn Strategy>>>>,
    mut stop_rx: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = wait_for_stop(&mut stop_rx) => break,
            msg = rx.recv() => {
                if let Some(entries) = msg {
                    down(&entries, commands.clone(), strategies.clone()).await;
                }
            }
        }
    }
}

async fn down(
    points: &[DownDataPoint],
    commands: Arc<AsyncMutex<Vec<Box<dyn Command>>>>,
    strategies: Arc<AsyncMutex<Vec<Box<dyn Strategy>>>>,
) {
    {
        let commands = commands.lock().await;
        for cmd in commands.iter() {
            if let Err(e) = cmd.down(points).await {
                tracing::error!("[{}] 处理下行点位出错: {}", cmd.name(), e);
            }
        }
    }

    {
        let strategies = strategies.lock().await;
        for strategy in strategies.iter() {
            if let Err(e) = strategy.down(points).await {
                tracing::error!("[{}] 处理下行点位出错: {}", strategy.name(), e);
            }
        }
    }
}

async fn run_strategy(
    strategies: Arc<AsyncMutex<Vec<Box<dyn Strategy>>>>,
    idx: usize,
    mut stop_rx: watch::Receiver<bool>,
) {
    let (name, schedule) = {
        let strategies = strategies.lock().await;
        let strategy = &strategies[idx];
        (strategy.name().to_owned(), strategy.schedule())
    };
    tracing::info!("[{}策略] 启动", name);
    {
        let mut strategies = strategies.lock().await;
        if let Err(e) = strategies[idx].on_start().await {
            tracing::error!("[{}策略] 启动失败: {}", name, e);
            return;
        }
    }
    match schedule {
        Schedule::Interval(dur) => {
            let mut ticker = tokio::time::interval(dur);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = wait_for_stop(&mut stop_rx) => break,
                    _ = ticker.tick() => {
                        let mut strategies = strategies.lock().await;
                        if let Err(e) = strategies[idx].on_tick().await {
                            tracing::error!("[{}策略] 执行出错: {}", name, e);
                        }
                    }
                }
            }
        }
        Schedule::Cron(expr) => {
            let cron_sched: cron::Schedule = match expr.parse() {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!("[策略] {} cron 解析失败: {}", name, e);
                    return;
                }
            };
            while let Some(next) = cron_sched.upcoming(chrono::Utc).next() {
                let delay = (next - chrono::Utc::now()).to_std().unwrap_or_default();
                tokio::select! {
                    _ = wait_for_stop(&mut stop_rx) => break,
                    _ = tokio::time::sleep(delay) => {
                        let mut strategies = strategies.lock().await;
                        if let Err(e) = strategies[idx].on_tick().await {
                            tracing::error!("[{}策略] 执行出错: {}", name, e);
                        }
                    }
                }
            }
        }
    }
    tracing::info!("[策略] {} 已停止", name);
}
