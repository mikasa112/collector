use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use collector_api::ApiApp;
use collector_core::config;
use collector_core::config::config_provider::{config_provider, init_config_provider};
use collector_core::dev::can_bus::SharedCanBus;
use collector_core::dev::manager::DevManager;
#[cfg(target_os = "linux")]
use collector_core::dock::iec104::Iec104Server;
use collector_core::dock::modbus::ModbusServer;
use collector_core::dock::mqtt::client::MqttClient;
use collector_core::runtime::core::get_runtime;
use collector_core::shutdown::ShutdownManager;
use collector_core::utils::database::close_database;
use collector_core::utils::database::{DatabaseConfig, init_database};
use collector_core::utils::eg25::{Eg25Info, Eg25Poller};
use collector_core::utils::taos::init_taos;
use collector_engine::emu::core::Emu;
use collector_script::ScriptManager;
use tokio::sync::{Mutex, watch};
use tracing::error;
use tracing_error::ErrorLayer;
use tracing_log::LogTracer;
use tracing_subscriber::fmt::format::FmtSpan;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, Layer, Registry, fmt};

#[inline]
pub fn init_tracing() -> Vec<tracing_appender::non_blocking::WorkerGuard> {
    let _ = LogTracer::builder().init();

    let mut guards = Vec::new();

    //API 模块日志
    let api_appender = tracing_appender::rolling::daily("logs", "api");
    let (non_blocking_api, guard_api) = tracing_appender::non_blocking(api_appender);
    guards.push(guard_api);

    let engine_appender = tracing_appender::rolling::daily("logs", "engine");
    let (non_blocking_engine, guard_engine) = tracing_appender::non_blocking(engine_appender);
    guards.push(guard_engine);

    let script_appender = tracing_appender::rolling::daily("logs", "script");
    let (non_blocking_script, guard_script) = tracing_appender::non_blocking(script_appender);
    guards.push(guard_script);

    let collector_appender = tracing_appender::rolling::daily("logs", "collector");
    let (non_blocking_collector, guard_collector) =
        tracing_appender::non_blocking(collector_appender);
    guards.push(guard_collector);

    // 控制台输出层
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_timer(fmt::time::ChronoLocal::rfc_3339())
        .with_level(true)
        .with_writer(std::io::stdout)
        .with_filter(EnvFilter::new("info,zbus=off"));

    // API 模块文件层 - 只记录 collector_api 模块的日志
    let api_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_api)
        .with_filter(EnvFilter::new("collector_api=debug"));

    // 收集器模块文件层 - 只记录 collector_core 模块的日志
    let collector_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_collector)
        .with_filter(EnvFilter::new("collector_core=debug"));

    // 引擎模块文件层 - 只记录 collector_engine 模块的日志
    let engine_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_engine)
        .with_filter(EnvFilter::new("collector_engine=debug"));

    // Lua 脚本子系统文件层
    let script_layer = fmt::layer()
        .with_span_events(FmtSpan::CLOSE)
        .with_ansi(false)
        .with_writer(non_blocking_script)
        .with_filter(EnvFilter::new("collector_script=debug"));

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let collector = Registry::default()
        .with(ErrorLayer::default())
        .with(env_filter)
        .with(api_layer)
        .with(collector_layer)
        .with(engine_layer)
        .with(script_layer)
        .with(fmt_layer);
    tracing::subscriber::set_global_default(collector).expect("Tracing collect error");
    guards
}

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Args {
    #[arg(short, long, value_name = "collector配置文件")]
    config: String,
}

/// 按配置初始化 MQTT 客户端，未启用或初始化失败时返回 `None`
fn init_mqtt_client(project: &mut config::Project) -> Option<MqttClient> {
    match MqttClient::from_project(project) {
        Ok(client) => client,
        Err(err) => {
            error!("failed to initialize mqtt client: {}", err);
            None
        }
    }
}

/// 构建设备管理器；若启用虚拟设备引擎（EMU），额外挂载虚拟设备
async fn build_dev_manager(
    devices: HashMap<String, config::Device>,
    can_bus: SharedCanBus,
) -> DevManager {
    let mut manager = DevManager::new(devices, can_bus);

    if config_provider().program().emu.enable {
        // 只有开启 TDengine 落库策略才初始化连接，未部署 TDengine 的项目不应因此启动失败
        if config_provider().program().emu.strategies.taos_writer {
            init_taos().await.expect("taos数据库初始化失败");
        }
        if let Err(e) = get_runtime().await {
            tracing::error!("EMU运行时配置错误: {}", e);
        }
        let emu = Emu::new().await;
        manager
            .add_device(Arc::new(Mutex::new(Box::new(emu))))
            .await;
    }
    // 协调控制（AGC/AVC）已并入 EMU，由 program.emu.strategies.coordinator 控制，
    // 在 Emu::new 内部按需注册，这里不再单独构建虚拟设备

    manager
}

/// 启动移远 EG25-GL 4G 模块状态采集（独立于 DataCenter，直接通过 WebSocket 推送）
fn start_eg25_poller(shutdown: &ShutdownManager) -> Option<watch::Receiver<Eg25Info>> {
    if !config_provider().program().eg25_gl.enable {
        return None;
    }
    const EG25_SERIAL_PATH: &str = "/dev/ttyUSB2";
    const EG25_BAUD_RATE: u32 = 115200;
    const EG25_POLL_INTERVAL: Duration = Duration::from_secs(30);
    Some(Eg25Poller::spawn(
        EG25_SERIAL_PATH.to_string(),
        EG25_BAUD_RATE,
        EG25_POLL_INTERVAL,
        shutdown.child_token(),
    ))
}

/// 按配置启动北向 Modbus TCP 服务器（未启用时跳过）
fn start_north_modbus_server(shutdown: ShutdownManager) {
    let program = &config_provider().program().north_modbus;
    if !program.enable {
        return;
    }
    let addr = format!(
        "{}:{}",
        program.north_modbus_host, program.north_modbus_port
    );
    match addr.parse() {
        Ok(addr) => match ModbusServer::new(&program.north_modbus_conf, addr) {
            Ok(server) => {
                tokio::spawn(server.start(shutdown));
            }
            Err(e) => error!("北向Modbus配置加载失败: {}", e),
        },
        Err(e) => error!("北向Modbus地址解析失败 {}: {}", addr, e),
    }
}

/// 按配置启动北向 IEC 104 子站（未启用时跳过）
#[cfg(target_os = "linux")]
fn start_north_iec104_server(shutdown: ShutdownManager) {
    let program = &config_provider().program().north_iec104;
    if !program.enable {
        return;
    }
    match Iec104Server::new(&program.conf, program) {
        Ok(server) => {
            tokio::spawn(server.start(shutdown));
        }
        Err(e) => error!("北向IEC104配置加载失败: {}", e),
    }
}

/// 北向 IEC 104 子站依赖 lib60870-C, 仅 Linux 支持
#[cfg(not(target_os = "linux"))]
fn start_north_iec104_server(_shutdown: ShutdownManager) {
    if config_provider().program().north_iec104.enable {
        error!("北向IEC104子站仅支持 Linux, 已忽略");
    }
}

/// 启动 HTTP/WebSocket API 服务器（未启用时跳过）
fn start_api_server(eg25_rx: Option<watch::Receiver<Eg25Info>>, shutdown: ShutdownManager) {
    let program = &config_provider().program().http;
    if !program.enable {
        return;
    }
    let api_server = ApiApp::new(program.ip.clone(), program.port, eg25_rx);
    tokio::spawn(api_server.start(shutdown));
}

/// 启动 Lua 脚本模组引擎（未启用时跳过）
fn start_script_engine(
    mqtt_client: Option<&MqttClient>,
    can_bus: SharedCanBus,
    shutdown: &ShutdownManager,
) {
    let program = &config_provider().program().mod_;
    if !program.enable {
        return;
    }
    let path = program.path.clone();
    let override_store = mqtt_client.map(|c| c.override_store.clone());
    let script_manager = ScriptManager::new(override_store, Some(can_bus));
    let script_token = shutdown.child_token();
    tokio::spawn(async move {
        if let Err(err) = script_manager.run(&path, script_token).await {
            error!("脚本模组引擎异常: {}", err);
        }
    });
}

/// 优雅关闭所有组件
async fn shutdown_all(mut manager: DevManager, mqtt_client: Option<MqttClient>) {
    manager.stop_all().await;
    close_database().await;
    if let Some(client) = mqtt_client.as_ref()
        && let Err(err) = client.stop().await
    {
        error!("failed to stop mqtt client: {}", err);
    }
}

pub async fn cmd() {
    let args = Args::parse();
    let mut project = match config::Configuration::new(args.config).await {
        Ok(p) => p,
        Err(e) => {
            error!("{}", e);
            return;
        }
    };
    project.load_device_configs().await;
    init_config_provider(project.project.program.clone());

    // 创建统一的关闭管理器
    let shutdown = ShutdownManager::new();

    let can_bus = SharedCanBus::default();

    let mqtt_client = init_mqtt_client(&mut project.project);

    // 数据库连接池需要在设备管理器（含虚拟设备引擎）启动前初始化好,
    // 且用户登录等 API 也依赖它,因此无条件初始化,不再受 emu.enable 影响
    let _sql_pool = init_database(DatabaseConfig::default())
        .await
        .expect("数据库初始化失败");

    let devices = std::mem::take(&mut project.project.devices);
    let mut manager = build_dev_manager(devices, can_bus.clone()).await;
    manager.start_all().await;

    let eg25_rx = start_eg25_poller(&shutdown);

    start_north_modbus_server(shutdown.clone());

    start_north_iec104_server(shutdown.clone());

    start_api_server(eg25_rx, shutdown.clone());

    start_script_engine(mqtt_client.as_ref(), can_bus, &shutdown);

    // 在后台监听关闭信号
    tokio::spawn(shutdown.clone().listen_shutdown_signal());

    // 等待关闭信号
    shutdown.wait_for_shutdown().await;

    shutdown_all(manager, mqtt_client).await;
}
